import { useEffect, useMemo, useState } from "react";
import { createPortal } from "react-dom";
import { app, errorText, listen, pdf, plugins, vaults, type PdfJob, type PdfOrder, type PdfPages, type PdfPlan, type PdfSource, type PdfStarted } from "../../api/index";
import { pages, shell, statusItems } from "../../shell/index";
import { Banner, Button, Checkbox, Dialog, EmptyState, ErrorState, Icon, IconButton, InfiniteList, Labeled, LoadingRows, Segmented, Switch, plural, toast, usePaging } from "../../ui/index";
import "./pdf.css";
import { formatSize } from "../../format";

type Props = {pluginId:string; vaultId:string; source:PdfSource; onClose:()=>void; remember?:boolean};
const fail = (e:unknown) => toast(errorText(e), {bad:true});

export function PdfDialog(props:Props) {
  const [plan,setPlan] = useState<PdfPlan>();
  const [error,setError] = useState("");
  const [retry,setRetry] = useState(0);
  const {vaultId,source,onClose} = props;
  useEffect(() => {
    let live = true;
    pdf.pdfPlan({vaultId,source}).then(p => { if (live) setPlan(p); }, e => { if (live) setError(errorText(e)); });
    return () => {live=false;};
  },[vaultId,source,retry]);
  if (plan?.clips.length) return <Options {...props} plan={plan} />;
  return <Dialog title="Clip to PDF" icon="pdf" onClose={onClose}>
    {error ? <ErrorState message={error} onRetry={() => {setError("");setRetry(retry+1);}}/> :
      plan ? <EmptyState title="No clips to save">Choose a folder with clips in it.</EmptyState> : <LoadingRows/>}
  </Dialog>;
}

function Pages({order}:{order:PdfOrder}) {
  const {vaultId,clipIds,title,look} = order;
  const [index,setIndex] = useState(0);
  const at = Math.min(index,clipIds.length-1);
  const [pages,setPages] = useState<PdfPages>();
  const [painted,setPainted] = useState(new Set<string>());
  const frames = (["cover","contents","clip"] as const).filter(key => pages?.[key]);
  const ready = !!pages && frames.every(key => painted.has(key));
  const failed = "The preview could not be displayed.";
  const [error,setError] = useState("");
  const [retry,setRetry] = useState(0);
  useEffect(() => {
    const clipId = clipIds[at];
    setError("");
    setPages(undefined);
    setPainted(new Set());
    if (!clipId) return;
    let live = true;
    const timer = setTimeout(() => {
      pdf.pdfPages({vaultId,clipIds,title,look,clipId}).then(next => {
        if (!live) return;
        if (!next.clip.trim()) setError(failed);
        else setPages(next);
      }, e => {if(live) setError(errorText(e));});
    },300);
    return () => { live=false;clearTimeout(timer); };
  },[vaultId,clipIds,title,look,at,retry]);
  useEffect(() => {
    if (ready || !clipIds.length || error) return;
    const timer = setTimeout(() => setError(failed), 20000);
    return () => clearTimeout(timer);
  }, [ready,error,clipIds,title,look,at,retry]);
  return <div aria-busy={!!clipIds.length && !ready && !error} className="pdf-preview" aria-label="PDF preview">
    {error ? <ErrorState message={error} onRetry={() => setRetry(retry+1)} /> :
      !clipIds.length ? <p>Select at least one clip.</p> : <>
      <div className="pp-line">
        <span role="status">{ready ? plural(pages.pages,"pages") : "Preparing pages…"} · {look.paper}</span>
        <IconButton icon="chevL" label="Previous clip" disabled={at<=0} onClick={() => setIndex(at-1)}/>
        Clip {at+1} of {clipIds.length}
        <IconButton icon="chevR" label="Next clip" disabled={at>=clipIds.length-1} onClick={() => setIndex(at+1)}/>
      </div>
      {!ready && <LoadingRows/>}
      <div className="pdf-paper" style={{opacity:ready ? 1 : 0}}>{pages && frames.map(key =>
        <iframe key={key} onError={() => setError(failed)} onLoad={event => {
          const frame = event.currentTarget;
          // Keep the sandbox opaque. Allow a paint between load and revealing the sheets.
          requestAnimationFrame(() => requestAnimationFrame(() => {
            if (frame.isConnected) setPainted(previous => new Set(previous).add(key));
          }));
        }} title={"PDF "+key} sandbox="" style={{aspectRatio:look.paper === "A4" ? "210/297" : "8.5/11"}}
          srcDoc={`<!doctype html><meta http-equiv="Content-Security-Policy" content="default-src 'none';img-src data:;style-src 'unsafe-inline';base-uri 'none';form-action 'none'">
          <style>body{padding:12%;overflow-wrap:anywhere;zoom:.64}img,svg{max-width:100%}${pages.style}
          body:has(.cover){margin:0;padding:0;zoom:1}.cover{height:100vh;padding:28vh 11vw 8vh}
          .cover .title,.cover .title[dir=rtl]{font-size:6.7vw;margin-bottom:4vw}.cover p{font-size:3vw}</style>${pages[key]}`} />)}
      </div>
    </>}
  </div>;
}

const toggles = {cover:"Cover page",contents:"Contents page",pictures:"Pictures",sourceAddress:"Source addresses",newPage:"Start each clip on a new page"};
function Options({pluginId,vaultId,plan,onClose,remember}:Props & {plan:PdfPlan}) {
  const [clips,setClips] = useState(plan.clips);
  const [excluded,setExcluded] = useState(new Set<string>());
  const [nested,setNested] = useState(true);
  const [title,setTitle] = useState(plan.title);
  const [fileName,setName] = useState(plan.fileName);
  const [folder,setFolder] = useState(plan.saveFolder);
  const [look,setLook] = useState(plan.look);
  const [keep,setKeep] = useState(!!remember);
  const [busy,setBusy] = useState(false);
  const [error,setError] = useState("");
  const [conflict,setConflict] = useState<Extract<PdfStarted,{kind:"fileExists"}>>();
  const available = useMemo(() => nested ? clips : clips.filter(c=>!c.nested),[nested,clips]);
  const clipIds = useMemo(() => available.filter(c=>!excluded.has(c.id)).map(c=>c.id),[available,excluded]);
  const {shown,more} = usePaging(available.length,40,String(nested));
  const order:PdfOrder = {vaultId,clipIds,title,look,folder,fileName,existing:"ask"};
  function move(i:number,step:number) {
    const next = [...clips], a = next.indexOf(available[i]!), b = next.indexOf(available[i+step]!);
    [next[a],next[b]] = [next[b]!,next[a]!];
    setClips(next);
    if (i+step === shown) more();
  }
  async function chooseFolder(){
    const {path}=await app.appPickFolder({startIn:folder,title:"Save PDF in"});
    if(!path)return;
    if(plan.plainWarning){
      const {vault}=await vaults.sessionGet();
      if(vault?.id!==vaultId)return;
      const normalize=(p:string)=>p.replaceAll("\\","/").toLowerCase().replace(/\/+$/,"")+"/";
      if(normalize(path).startsWith(normalize(vault.path))){
        setError("Choose a folder outside the encrypted vault.");
        return;
      }
    }
    setFolder(path);setError("");
  }
  async function make(existing:PdfOrder["existing"]) {
    if (busy) return;
    setBusy(true);setError("");
    try {
      if (keep || remember) await plugins.pluginOptionsRemember({vaultId,pluginId,
        values:keep ? {paper:look.paper,cover:look.cover,pictures:look.pictures} : null});
      const result = await pdf.pdfMake({...order,existing,...(existing === "replace" && conflict ? {replaceToken:conflict.replaceToken} : {})});
      if (result.kind === "fileExists") setConflict(result);
      else onClose();
    } catch(e) { setConflict(undefined);setError(errorText(e)); }
    finally { setBusy(false); }
  }
  if (conflict) return <Dialog title="A PDF with this name already exists" onClose={()=>setConflict(undefined)}
    footer={<div className="pp-footer"><Button disabled={busy} onClick={()=>setConflict(undefined)}>Cancel</Button>
      <Button kind="danger" disabled={busy} onClick={()=>void make("replace")}>Replace</Button>
      <Button kind="primary" disabled={busy} onClick={()=>void make("keepBoth")}>Keep both</Button></div>}>
    Keep both to save the new file as <bdi>{conflict.freeName}</bdi>. Replace overwrites <bdi>{conflict.fileName}</bdi>.
  </Dialog>;
  return <Dialog width={1040} title="Clip to PDF" icon="pdf" onClose={()=>{if(!busy)onClose();}}
    footer={<div className="pp-footer"><span className="grow">{error ? <span role="alert">{error}</span> :
      plan.plainWarning ? <strong className="pdf-warning">This PDF is unencrypted. Save it outside the vault.</strong> : "You can keep working while it is made."}</span>
      <Button disabled={busy} onClick={onClose}>Cancel</Button>
      <Button kind="primary" disabled={busy || !clipIds.length || !title.trim() || !folder || !fileName.trim() || /[<>:"/\\|?*]/.test(fileName)}
        onClick={()=>void make("ask")}>{busy ? "Starting…" : "Create PDF"}</Button></div>}>
    <fieldset disabled={busy} className="pdf-layout">
      <div className="pdf-settings">
        <Labeled label="Title"><input className="input" dir="auto" value={title} onChange={e=>setTitle(e.target.value)}/></Labeled>
        <h3>Clips and their order</h3>
        {plan.clips.some(c=>c.nested) && <Switch label="Include subfolders" on={nested} onChange={setNested}>Include subfolders</Switch>}
        {available.length > 8 && <div className="pp-line"><Button size="sm" onClick={()=>setExcluded(new Set())}>Select all</Button>
          <Button size="sm" onClick={()=>setExcluded(new Set(clips.map(c=>c.id)))}>Clear all</Button>{clipIds.length} selected</div>}
        <div className="pdf-clips" style={{height:Math.min(230,available.length*32+(available.length>1?48:0))}}>
          <InfiniteList keepKey={"pdf-"+vaultId+"-"+nested} noun="clips" shown={shown} total={available.length} onMore={more}>
            {available.slice(0,shown).map((c,i)=><div className="row" key={c.id} data-idx={i}>
              <Checkbox label={c.title} on={!excluded.has(c.id)} onChange={on=>{
                const next = new Set(excluded);
                if(on) next.delete(c.id); else next.add(c.id);
                setExcluded(next);
              }}/>
              <span className="grow trunc" title={c.title} dir="auto">{c.title}</span>
              <IconButton small label="Move up" icon="chevU" disabled={!i} onClick={()=>move(i,-1)}/>
              <IconButton small label="Move down" icon="chevD" disabled={i===available.length-1} onClick={()=>move(i,1)}/>
            </div>)}
          </InfiniteList>
        </div>
        <h3>Include</h3>
        {(Object.keys(toggles) as (keyof typeof toggles)[]).map(key=><Switch key={key} label={toggles[key]} on={look[key]}
          onChange={on=>setLook({...look,[key]:on})}>{toggles[key]}</Switch>)}
        <h3>Paper</h3>
        <Segmented label="Paper" value={look.paper} options={[{id:"A4",label:"A4"},{id:"Letter",label:"Letter"}]}
          onChange={paper=>setLook({...look,paper})}/>
        <Switch label="Use these next time" hint="Paper, cover and pictures" on={keep} onChange={setKeep}/>
        <Labeled label="File name" problem={/[<>:"/\\|?*]/.test(fileName) ? "Remove special characters from the file name." : null}>
          <input className="input" dir="auto" value={fileName} onChange={e=>setName(e.target.value)}/></Labeled>
        <h3>Save in</h3><p dir="auto">{folder}</p>
        <Button icon="folder" onClick={()=>chooseFolder().catch(fail)}>Choose folder</Button>
      </div>
      <Pages order={order}/>
    </fieldset>
  </Dialog>;
}

export function PdfStatus() {
  const [job,setJob] = useState<PdfJob | null>(null);
  const [hidden,setHidden] = useState("");
  useEffect(()=>{
    let live=true, version=0, vaultId="";
    function read() {
      const n=++version;
      if(vaultId) pdf.pdfJob({vaultId}).then(next=>{if(live && n===version)setJob(next);},()=>{if(n===version)setJob(null);});
    }
    const session = listen("session-changed",s=>{
      setJob(null);
      vaultId=s.state==="open" ? s.vault?.id ?? "" : "";
      read();
    });
    const jobs = listen("job-changed",({job})=>{if(job.kind==="pdf" && job.vaultId===vaultId)read();});
    vaults.sessionGet().then(s=>{if(live && !version && s.state==="open"){vaultId=s.vault?.id ?? "";read();}},fail);
    return ()=>{live=false;void session.then(off=>off());void jobs.then(off=>off());};
  },[]);
  if(!job?.vaultId || job.phase==="cancelled") return null;
  const ref={vaultId:job.vaultId,jobId:job.id};
  const done=job.phase==="done", failed=job.phase==="failed";
  const percent=Math.round(job.done*100/Math.max(1,job.total));
  return <>
    <button type="button" className="si" data-tip="Show the PDF card" onClick={()=>setHidden("")}><Icon name="pdf" size={14}/>{done ? "PDF ready" : failed ? "PDF failed" : "Making PDF · "+percent+"%"}</button>
    {hidden!==job.id && createPortal(<aside className="pdf-job" aria-label="PDF job">
      <div className="row"><Icon name={done?"check":"pdf"}/><strong role="status" className="grow">{done ? <><bdi>{job.fileName}</bdi> is ready</> :
        failed ? "Couldn’t create PDF" : <>Making <bdi>{job.fileName}</bdi></>}</strong>
        {done || failed ? <IconButton icon="x" label="Dismiss PDF" onClick={()=>setHidden(job.id)}/> :
          <Button size="sm" onClick={()=>pdf.pdfStop(ref).catch(fail)}>Cancel</Button>}</div>
      {done ? <>
        <p>{plural(job.pages,"pages")} · {plural(job.clips,"clips")} · {formatSize(job.bytes)} · <bdi>{job.folder}</bdi></p>
        {job.missingPictures>0 && <Banner title={plural(job.missingPictures,"pictures")+" missing"}/>}
        {job.skipped.map(c=><Banner key={c.id} title={"Skipped "+c.title}>{c.reason}{pages.get("clips.clip") && <Button size="sm" onClick={()=>shell.open("clips.clip",{id:c.id})}>Open the clip</Button>}</Banner>)}
        <div className="row"><Button kind="primary" onClick={()=>pdf.pdfShow({...ref,how:"open"}).catch(fail)}>Open PDF</Button>
          <Button onClick={()=>pdf.pdfShow({...ref,how:"reveal"}).catch(fail)}>Show in folder</Button></div>
      </> : failed ? <><p>{job.error?.message}</p><Button onClick={()=>pdf.pdfAgain(ref).catch(fail)}>Try again</Button></> :
        <><progress aria-label="Making PDF" value={job.done} max={job.total}/>
        <p>{job.done} of {job.total} · {percent}% · <bdi>{job.current}</bdi></p><p>You can keep reading and clipping.</p></>}
    </aside>, document.body)}
  </>;
}
statusItems.add({id:"plugins.pdf",order:10,side:"right",component:PdfStatus});

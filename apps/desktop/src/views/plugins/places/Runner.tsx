import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { createRoot } from "react-dom/client";
import { app, errorText, listen, plugins, type Contribution, type FieldValues, type PluginDetail, type RunInput, type RunResult } from "../../../api/index";
import type { CodeBlockPreview, CommandRequest, CommandResult, PluginCommand } from "../../../editor/types";
import { Button, Dialog, LoadingRows, Switch, toast } from "../../../ui/index";
import { useTheme } from "../../../shell/index";
import { PdfDialog } from "../../pdf";
import { Fields, initial, permission, Permissions, submitted } from "../Fields";
import { pin, PluginPreviewFrame, PluginStatus, reportError, useContributions } from "./index";
import { formatSize } from "../../../format";

interface Request {
  vaultId:string;
  c:Contribution;
  input:RunInput;
  editor?:CommandRequest;
  finish:(result?:CommandResult)=>void;
}

export function usePluginRunner(vaultId:string) {
  const places = useContributions(vaultId);
  const [request,setRequest] = useState<Request>();
  const current = useRef<Request>();
  useEffect(()=>{
    function clear() { current.current?.finish(); }
    const sub = listen("session-changed",clear);
    return ()=>{ clear(); void sub.then(off=>off()); };
  },[vaultId]);

  const start = useCallback((c:Contribution,input:RunInput,editor?:CommandRequest) =>
    new Promise<CommandResult>(resolve=>{
      if(current.current) {
        toast("Finish the current plugin command first.");
        return resolve({nothing:"Command already running."});
      }
      function cancel(){finish();}
      function finish(result?:CommandResult) {
        if(current.current !== req) return;
        editor?.signal.removeEventListener("abort",cancel);
        current.current=undefined;
        setRequest(undefined);
        resolve(result ?? {nothing:"Stopped."});
      }
      const req={vaultId,c,input,editor,finish};
      current.current=req;
      editor?.signal.addEventListener("abort",cancel);
      setRequest(req);
    }),[vaultId]);

  const run=useCallback((c:Contribution,input:RunInput)=>{
    void start(c,c.input==="none"?{kind:"none"}:input);
  },[start]);
  const editor = useMemo(()=>{
    const commands:PluginCommand[]=[];
    const codeBlockPreviews:CodeBlockPreview[]=[];
    const toolbar=places?.editorToolbar ?? [];
    for(const c of [...toolbar,...places?.slashMenu ?? []]) {
      if(c.input==="clip" || c.input==="clips") continue;
      const id=c.pluginId+"."+c.command;
      const place=c.place==="slashMenu"?"slash":"toolbar";
      const previous=commands.find(x=>x.id===id);
      if(previous) {
        previous.places=[...previous.places,place];
        previous.keywords+=" "+c.title+" "+c.keywords.join(" ");
        continue;
      }
      commands.push({id,plugin:{id:c.pluginId,name:c.pluginName},label:c.title,icon:c.icon,keywords:c.keywords.join(" "),
        places:[place],input:c.input==="none"?"selection":c.input,waitsForUser:true,
        run:r=>start(c,c.input==="none"?{kind:"none"}:{kind:r.input,text:r.text,block:r.block,direction:r.direction},r)});
    }
    for(const c of places?.codeBlocks ?? []) {
      const previewId=c.preview;
      if(!c.key || !previewId || !c.ready) continue;
      codeBlockPreviews.push({language:c.key,plugin:{id:c.pluginId,name:c.pluginName},mount(el,code){
        const root=createRoot(el);
        const update=(text:string)=>root.render(<PluginPreviewFrame vaultId={vaultId} pluginId={c.pluginId} name={c.pluginName}
          previewId={previewId} options={{}} input={{kind:"block",text,block:"code",direction:"ltr"}}/>);
        update(code);
        return {update,destroy:()=>queueMicrotask(()=>root.unmount())};
      }});
    }
    return {commands,codeBlockPreviews,pinnedPlugins:toolbar.filter(c=>c.pinned).map(c=>c.pluginId),
      onPinnedPluginsChange(ids:string[]){for(const c of toolbar)if(c.pinned!==ids.includes(c.pluginId))void pin(c);}};
  },[places,start,vaultId]);

  return {places,editor,run,
    dialogs:request?.vaultId===vaultId ? <Run key={request.c.pluginId+request.c.command} {...request}/> : null};
}

function Run(req:Request) {
  const {c,vaultId,finish}=req;
  const [p,setPlugin]=useState<PluginDetail>();
  const [busy,setBusy]=useState(false);
  const close=()=>finish();
  useEffect(()=>{
    let live=true;
    plugins.pluginGet({vaultId,pluginId:c.pluginId}).then(detail=>{
      if(live)setPlugin(detail);
    },e=>{if(live){reportError(e);finish();}});
    return ()=>{live=false;};
  },[vaultId,c,finish]);
  if(!p)return <Dialog title={c.title} onClose={close}><LoadingRows/></Dialog>;
  if(!p.allowedHere) {
    const name=p.allowances.find(a=>a.vaultId===vaultId)?.vaultName;
    function allow(keep:"once"|"always") {
      setBusy(true);
      plugins.pluginAllow(permission(p!,vaultId,keep)).then(setPlugin,reportError).finally(()=>setBusy(false));
    }
    return <Dialog title={c.output==="pdf"?"Let Clip to PDF draw pages?":"Allow "+p.name+"?"} icon={c.output==="pdf"?"pdf":"puzzle"}
      onClose={close} footer={<div className="pp-footer"><Button kind="quiet" onClick={close}>Not now</Button><span className="sp"/>
        <Button disabled={busy} onClick={()=>allow("once")}>Allow this time</Button>
        <Button kind="primary" disabled={busy} onClick={()=>allow("always")}>Always allow in this vault</Button></div>}>
      {c.output==="pdf" && <p>Clip to PDF lays out your clips in a hidden window on this computer. Windows calls this drawing on screen. The plugin cannot see your screen or other windows.</p>}
      <Permissions value={p.permissions}/>
      <p>This applies only to <bdi>{name}</bdi>. “This time” lasts until the vault closes.</p>
    </Dialog>;
  }
  if(c.output==="pdf") {
    const input=req.input;
    if(input.kind==="clips" || input.kind==="folder" || input.kind==="clip")
      return <PdfDialog pluginId={p.id} vaultId={vaultId} source={input.kind==="clip"?{kind:"clips",ids:[input.id]}:input}
        remember={!!Object.keys(p.rememberedOptions).length} onClose={close}/>;
    return <Dialog title="Clip to PDF" onClose={close}>Choose clips or a folder first.</Dialog>;
  }
  return <Command {...req} p={p}/>;
}

function Command({p,c,input,finish,vaultId,editor}:Request & {p:PluginDetail}) {
  const theme=useTheme();
  const command=p.commands.find(x=>x.name===c.command);
  const fields=p.options.filter(f=>command?.options.includes(f.key));
  const [values,set]=useState(()=>initial(fields,p.rememberedOptions));
  const [remember,keep]=useState(()=>fields.some(f=>Object.hasOwn(p.rememberedOptions,f.key)));
  const [options,submit]=useState<FieldValues | null>(fields.length ? null : {});
  const [file,setFile]=useState<Extract<RunResult,{kind:"file"}>>();
  const [busy,setBusy]=useState(false);
  const liveFile=useRef(true);
  useEffect(()=>{liveFile.current=true;return ()=>{liveFile.current=false;};},[]);
  const close=()=>finish();
  useEffect(()=>{
    if(!options) return;
    let live=true, running=false;
    const runId=crypto.randomUUID();
    async function execute() {
      if(fields.some(f=>f.remember)) {
        const saved={...p.rememberedOptions};
        for(const f of fields) delete saved[f.key];
        if(remember)Object.assign(saved,submitted(fields,values,true));
        await plugins.pluginOptionsRemember({vaultId,pluginId:p.id,values:Object.keys(saved).length?saved:null});
      }
      if(!live)return;
      editor?.beginExecution?.();
      running=true;
      const result=await plugins.pluginRun({vaultId,pluginId:p.id,command:c.command,runId,input,options:options!,theme});
      running=false;
      if(!live)return;
      switch(result.kind) {
        case "edit": case "edit_after":
          if(editor) return finish(result.kind==="edit"?{edit:{replace:result.replace}}:{edit:{insertAfter:result.insertAfter}});
          toast("Run this command in the editor.",{bad:true});break;
        case "file": setFile(result);return;
        case "error": case "nothing":
          if(editor)return finish(result.kind==="error"?{error:result.text}:{nothing:result.text});
          toast(result.text,{bad:result.kind==="error"});break;
        case "done": toast(c.title+" finished.");break;
      }
      finish({nothing:"Done."});
    }
    const timer=setTimeout(()=>execute().catch(e=>{running=false;if(live){reportError(e);finish();}}),0);
    return ()=>{live=false;clearTimeout(timer);if(running)void plugins.pluginRunCancel({runId}).catch(reportError);};
  },[options]);

  if(file) return <Dialog title="Save plugin file" onClose={close} footer={<>
    <Button onClick={close}>Cancel</Button><Button kind="primary" disabled={busy} onClick={async()=>{
      setBusy(true);
      try {
        const {path}=await app.appPickFile({save:true,suggestedName:file.suggestedName});
        if(!path || !liveFile.current)return;
        await plugins.pluginFileSave({fileId:file.fileId,path});
        toast("File saved.");finish({nothing:"File saved."});
      } catch(e){reportError(e);} finally{setBusy(false);}
    }}>Save as…</Button></>}>
    <bdi>{file.suggestedName}</bdi> · {file.format} · {formatSize(file.sizeBytes)}
    <p>The exported file is outside vault encryption.</p>
  </Dialog>;
  if(options)return <Dialog title={c.title} onClose={close}><PluginStatus name={p.name} stop={close}/></Dialog>;
  return <Dialog title={c.title} onClose={close} width={620} footer={<>
    <Button onClick={close}>Cancel</Button><Button form="pp-command" kind="primary" submit>{c.output==="edit"?"Insert":"Run"}</Button></>}>
    <form id="pp-command" onSubmit={e=>{e.preventDefault();submit(submitted(fields,values));}}>
      <Fields fields={fields} values={values} set={set} vaultId={vaultId}/>
      {fields.some(f=>f.remember) && <Switch label="Use these next time" on={remember} onChange={keep}>Use these next time</Switch>}
      {c.preview && <PluginPreviewFrame name={p.name} vaultId={vaultId} pluginId={p.id} previewId={c.preview} options={submitted(fields,values)} input={input}/>}
    </form>
  </Dialog>;
}

import { useState } from "react";
import { createRoot } from "react-dom/client";
import { clips, plugins, vaults } from "../../api/index";
import { NoteEditor } from "../../editor";
import { setTheme } from "../../shell/index";
import { Button, Dialog, Layer, openMenu } from "../../ui/index";
import "../../styles/index.css";
import { PdfStatus } from "../pdf";
import "./register";
import { PluginsPanel } from "./index";
import { PluginPanels, PluginToolbar, pluginMenu, usePluginRunner } from "./places";

function Fixture({vaultId,ids}:{vaultId:string;ids:string[]}) {
  const [settings,show]=useState(true);
  const [title,setTitle]=useState("Plugins");
  const {places,dialogs,editor,run}=usePluginRunner(vaultId);
  const input={kind:"clip",id:ids[0]!} as const;
  return <>
    <Layer/>
    <div className="row"><Button onClick={()=>show(true)}>Settings</Button>
      <PluginToolbar items={places?.clipToolbar} input={input} run={run}/>
      <Button onClick={e=>openMenu(e.currentTarget,pluginMenu(places?.export,{kind:"clips",ids},run))}>Export</Button>
      <Button onClick={e=>openMenu(e.currentTarget,pluginMenu(places?.folderMenu,{kind:"folder",path:""},run))}>Folder</Button>
    </div>
    <PluginPanels vaultId={vaultId} items={places?.sidebarPanel} input={input} run={run}/>
    <div style={{height:440}}><NoteEditor value={"One\nTwo\nThree"} {...editor}/></div>
    {settings && <Dialog title={title} width={740} onClose={()=>show(false)}>
      <PluginsPanel vaultId={vaultId} onTitle={setTitle}/>
    </Dialog>}
    {dialogs}<PdfStatus/>
  </>;
}
async function mount(){
  const params=new URLSearchParams(location.search);
  setTheme(params.get("theme")==="dark"?"dark":"light");
  const s=await vaults.sessionGet();
  const vaultId=s.vault!.id;
  const ids=s.state==="open"?(await clips.clipsPage({vaultId,query:{},limit:10})).items.map(x=>x.id):[];
  if(params.has("revoke")) await plugins.pluginTakeBack({vaultId,pluginId:"clip-to-pdf"});
  createRoot(document.getElementById("root")!).render(<Fixture vaultId={vaultId} ids={ids}/>);
}
void mount();

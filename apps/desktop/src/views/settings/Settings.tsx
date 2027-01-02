import { useEffect, useState, type ReactNode } from "react";
import { app, feeds, folders, settings, vaults, views, type AppInfo, type AppSettings, type VaultSettings, type VaultSummary } from "../../api/index";
import { keysOf, listCommands, pages, pretty, setTheme, shell } from "../../shell/index";
import { Button, Chip, confirm, Dialog, Field, Icon, IconButton, Keys, Segmented, Switch, toast, type IconName } from "../../ui/index";
import { state, type VaultActions } from "../vaults";
import { Migration, type Operation } from "../vaults/Migration";
import { ObsidianButton } from "../obsidian";
import { PluginsPanel } from "../plugins";
import { lookOf, patchLib, setLook, useLib } from "../feeds/data.ts";
import { Agents, Categories } from "./Access";
import { Browser } from "./Browser";
import { Security } from "./Security";
import { AboutUpdates } from "../update";
import { problem, Row, useEvent, useLoad } from "./shared";

const sections = {
  general: ["Vault and files","folder","folder path other notes export plain markdown pdf import obsidian"],
  security: ["Encryption and lock","shield","passphrase password recovery key windows hello timer waiting decrypt"],
  clipping: ["Clipping","clip","folder article page selection pictures unread"],
  reading: ["Feeds and reading","feed","unread layout magazine articles"],
  categories: ["Categories","folder","rename delete feeds"],
  suggest: ["Suggestions","wand","learn reading history reset"],
  vaults: ["Vaults","vault","switch manage create add rename remove"],
  appearance: ["Appearance and start","theme","theme dark light pictures startup windows"],
  editor: ["Editor and notes","edit","properties visual markdown source slash menu"],
  browser: ["Browser","globe","extension chrome edge connect"],
  keys: ["Keyboard shortcuts","kbd","hotkeys commands"],
  plugins: ["Plugins","puzzle","add-ons catalog install permissions pdf commands"],
  agents: ["AI agents","agent","mcp server port key access vscode"],
  about: ["About","info","version app data folder update updates check what's new release notes"]
} as const satisfies Record<string, readonly [string, IconName, string]>;
export type Section = keyof typeof sections;

export function Settings({ initial, catalog, vault, info, listed, features, open, close, manage, waiting }: VaultActions & {
  initial: Section; /** With "plugins": start on the catalog page. */ catalog?: boolean; vault: VaultSummary; info: AppInfo; close: () => void; manage: () => void; waiting: () => void;
}) {
  const [selected, select] = useState(initial);
  const [search, query] = useState("");
  // A command may ask for another section while the window is open.
  useEffect(() => { select(initial); query(""); setPluginTitle(""); }, [initial, catalog]);
  const [operation, launch] = useState<Operation>();
  // Plugins has pages of its own (the catalog, one plugin); the window shows their title as its own.
  const [pluginTitle, setPluginTitle] = useState("");
  const vaultId = vault.id;
  const prefs = useLoad(app.appSettingsGet);
  // The theme button of the ribbon, the tray or another window may change a setting while this one is open.
  useEvent("app-settings-changed", () => prefs.reload());
  const local = useLoad(() => settings.vaultSettingsGet({ vaultId }));
  const tree = useLoad(() => folders.foldersTree({ vaultId }));
  const followed = useLoad(() => feeds.feedsList({ vaultId }));
  // The reader keeps its layout with the vault's view of articles; the setting is the same choice, so both are written.
  const reader = useLib();
  const groups: [ReactNode, Section[]][] = [
    [<>Vault · <bdi>{vault.name}</bdi></>, ["general", "security", "clipping", "reading", "categories", "suggest"]],
    ["This app, every vault", ["vaults", "appearance", "editor", "browser", "keys"]],
    ["Add-ons", ["plugins", "agents"]], ["ClipCatcher", ["about"]]
  ];
  const matches = groups.flatMap(([, ids]) => ids).filter(id => (id !== "security" || features.encryption) &&
    (id !== "vaults" || features.vaults) && (id !== "agents" || features.agentVaultAccess) &&
    search.toLowerCase().trim().split(/\s+/).every(word => sections[id].join(" ").toLowerCase().includes(word)));
  const id = matches.includes(selected) ? selected : matches[0];
  const scoped = id && groups[0]![1].includes(id);
  function change(change: Partial<AppSettings>) {
    void app.appSettingsSet({ change }).then(value => { prefs.set(value); if (change.theme) setTheme(value.theme); }, problem);
  }
  function save(change: Partial<VaultSettings>) {
    void settings.vaultSettingsSet({ vaultId, change }).then(local.set, problem);
  }
  async function clear(history: boolean) {
    const title = history ? "Clear reading history" : "Reset suggestions";
    if (!await confirm({ title: title + "?", action: title, danger: true })) return;
    const { undo } = await (history ? settings.learningClear : settings.learningReset)({ vaultId });
    toast(history ? "Reading history cleared." : "Suggestions reset.", undo ? {
      undo: () => void settings.learningUndo({ vaultId, token: undo.token }).catch(problem)
    } : {});
  }
  function body() {
    const a = prefs.value, v = local.value, t = tree.value;
    if (id === "browser") return <Browser/>;
    if (id === "plugins") return <PluginsPanel key={catalog ? "catalog" : "installed"} vaultId={vaultId} onTitle={setPluginTitle} catalog={catalog}/>;
    if (id === "agents") return <Agents listed={listed} vault={vault}/>;
    if (id === "about") return <><AboutUpdates version={info.version} settings={a} change={change}/>
      <Row title="App data" hint={<bdi>{info.dataFolder}</bdi>}><Button onClick={() => void app.appRevealDataFolder().catch(problem)}>Show data folder</Button></Row></>;
    if (id === "keys") return listCommands().filter(c => keysOf(c).length).map(c =>
      <Row key={c.id} title={c.title}>{keysOf(c).map(k => <Keys key={k} keys={pretty(k)}/>)}</Row>);
    if (id === "vaults") return <><p>Each vault has its own clips, folders, tags, feeds and settings. One is open at a time.</p>
      {listed.map(item => <Row key={item.id} title={item.name} hint={<bdi>{item.path}</bdi>}><Chip>{state(item)}</Chip>
        {item.open ? <Chip on>Open now</Chip> : <Button onClick={() => void open(item)}>Open</Button>}</Row>)}
      <Button kind="primary" onClick={manage}>Manage vaults</Button></>;
    if (id === "categories") return <Categories vaultId={vaultId}/>;
    if (id === "security") return <Security {...{ vault, features, launch, waiting }} lockNow={() => void open(vault, true)}/>;
    if (!a) return prefs.pending;
    if (id === "appearance") return <>
      <Row title="Theme"><Segmented label="Theme" value={a.theme} options={[{ id:"system", label:"System" },{ id:"light", label:"Light" },{ id:"dark", label:"Dark" }]} onChange={theme => change({ theme })}/></Row>
      <Row title="Show pictures" hint="When off, lists, articles and clips show no pictures, and the app fetches none from the web."><Switch label="Show pictures" on={a.pictures} onChange={pictures => change({ pictures })}/></Row>
      <Row title="Open at startup" hint={`Starts hidden in the ${navigator.platform.startsWith("Mac") ? "menu bar" : "tray"} when you sign in, so the browser button can save.`}><Switch label="Open at startup" on={a.openAtStartup} onChange={openAtStartup => change({ openAtStartup })}/></Row></>;
    if (id === "editor") return <>
      <Row title="Properties on a clip" hint="How properties start when you open a clip or note."><Segmented label="Properties" value={a.propertiesDefault}
        options={[{ id:"open", label:"Always open" },{ id:"closed", label:"Always closed" },{ id:"left", label:"As I left them" }]} onChange={propertiesDefault => change({ propertiesDefault })}/></Row>
      <Row title="Editing starts in"><Segmented label="Editing starts in" value={a.editorStartsIn} options={[{ id:"visual", label:"Visual" },{ id:"source", label:"Markdown source" }]} onChange={editorStartsIn => change({ editorStartsIn })}/></Row>
      <Row title="Slash menu" hint="Type / after a space or on an empty line to insert a heading, list or table."><Switch label="Slash menu" on={a.slashMenu} onChange={slashMenu => change({ slashMenu })}/></Row></>;
    if (!v) return local.pending;
    if (id === "suggest") return <><p>Suggestions are made on this PC. You decide whether to use them.</p>
      <Row title="Learn from reading activity" hint="Use what you open and finish to suggest categories and folders."><Switch label="Learn from reading activity" on={v.learnFromReading} onChange={learnFromReading => save({ learnFromReading })}/></Row>
      <Row title="Reading history"><Button onClick={() => void clear(true).catch(problem)}>Clear history</Button></Row>
      <Row title="Reset suggestions" hint="Forget what was learned and start from folder names again."><Button onClick={() => void clear(false).catch(problem)}>Reset</Button></Row></>;
    if (id === "reading") return <>
      <Row title="Show only unread" hint="Open feeds and categories on unread articles."><Switch label="Show only unread" on={v.feedsUnreadOnly} onChange={feedsUnreadOnly => { save({ feedsUnreadOnly });
        // Off means read and unread: the vault's view of articles follows, or it would go on showing unread only.
        if (reader.view) void views.viewSave({ vaultId, view: { ...reader.view, status: feedsUnreadOnly ? "unread" : "all" } }).then(view => patchLib({ view }), problem); }}/></Row>
      <Row title="Layout for articles"><select className="input" aria-label="Layout for articles" value={reader.view ? lookOf(reader).layout : v.articleLayout} onChange={e => { const articleLayout = e.target.value as VaultSettings["articleLayout"];
        save({ articleLayout }); void setLook({ layout: articleLayout }).catch(problem); }}>
        {["list","expanded","column","card","magazine"].map(x => <option key={x} value={x}>{x[0]!.toUpperCase() + x.slice(1)}</option>)}</select></Row>
      {pages.get("feeds.manage") && <Row title="Check feeds"><Button onClick={() => { close(); shell.open("feeds.manage"); }}>Manage feeds</Button></Row>}</>;
    if (!t) return tree.pending;
    if (id === "clipping") return <>
      <Row title="Folder for the next clip"><select className="input" aria-label="Folder for the next clip" dir="auto" value={v.defaultFolder} onChange={e => save({ defaultFolder: e.target.value })}>
        {t.folders.map(f => <option key={f.path} dir="auto">{f.path}</option>)}</select></Row>
      <Row title="What to save" hint={v.whatToSave === "selection" ? "Selection needs something selected in the browser. A clip made here, from an address or a feed article, saves the article."
        : v.whatToSave === "page" ? "The whole page as converted text, with what surrounds the article." : "The article itself, without menus and side columns."}><Segmented label="What to save" value={v.whatToSave} options={[{ id:"article",label:"Article" },{ id:"page",label:"Page" },{ id:"selection",label:"Selection" }]} onChange={whatToSave => save({ whatToSave })}/></Row>
      <Row title="Keep pictures in the vault" hint="A new clip gets a copy of its pictures and reads offline. When off, a clip loads its pictures from their sites when you open it."><Switch label="Keep pictures in the vault" on={v.keepPictures} onChange={keepPictures => save({ keepPictures })}/></Row>
      <Row title="Show only unread in clip folders"><Switch label="Show only unread in clip folders" on={v.clipsUnreadOnly} onChange={clipsUnreadOnly => save({ clipsUnreadOnly })}/></Row></>;
    return <>
      <Row title="Vault" hint={<code dir="auto">{vault.path}</code>}><Button onClick={() => void vaults.vaultReveal({ vaultId }).catch(problem)}>Show folder</Button>
        {features.vaults && <Button onClick={manage}>Switch or manage vaults</Button>}</Row>
      <Row title="What is in it" hint={t.clips + " clips in " + t.folders.length + " folders" + (followed.value ? ", " + followed.value.length + " feeds." : ".")}><Chip icon="vault">{state(vault)}</Chip></Row>
      <Row title="Other notes" hint={t.otherNotes + " Markdown files made outside ClipCatcher. They are never changed or encrypted."}><Switch label="Show other notes" on={v.showOtherNotes} onChange={showOtherNotes => save({ showOtherNotes })}/></Row>
      {features.vaults && <Row title="Import from Obsidian" hint="Copies an Obsidian vault into a folder of this vault, or into a new vault. Its folders stay as they are in Obsidian."><ObsidianButton before={close}/></Row>}
      {features.migration && <Row title="Export as plain Markdown" hint="A plain copy of everything in a folder you choose. The copy is not encrypted."><Button onClick={() => launch("export_plain")}>Export</Button></Row>}
      <Row title="PDFs and exports" hint={v.exportFolder ? <bdi>{v.exportFolder}</bdi> : "No folder chosen yet. Clip to PDF shows where a file goes before it makes it."}><Button onClick={() => void app.appPickFolder({ title: "Choose a folder for plain files outside the vault" }).then(({ path }) => { if (path) save({ exportFolder: path }); }, problem)}>Choose folder</Button></Row></>;
  }
  // A step that changes files (encrypt, export, new key) shows alone; settings come back when it closes.
  if (operation) return <Migration vault={vault} hello={features.hello} operation={operation} close={() => launch(undefined)}/>;
  return <Dialog title="Settings" width={920} onClose={close} hideTitle bare easy>
    <div className="pref-window"><nav aria-label="Settings sections">
      <Field icon="search" type="search" label="Search settings" placeholder="Search settings" value={search} onChange={e => query(e.target.value)}
        onKeyDown={e => { if (e.key === "Escape" && search) { e.stopPropagation(); query(""); } }}/>
      {groups.map(([heading, ids], i) => ids.some(item => matches.includes(item)) && <section key={i}>
        <h3>{heading}</h3>{ids.filter(item => matches.includes(item)).map(item => <button key={item} aria-current={id === item}
          onClick={() => { setPluginTitle(""); select(item); }}><Icon name={sections[item][1]}/>{sections[item][0]}</button>)}</section>)}
    </nav><div className="pref-main"><header><h2 dir="auto">{id === "plugins" && pluginTitle ? pluginTitle : id ? sections[id][0] : "No matching settings"}</h2><IconButton icon="x" label="Close settings" keys="Esc" onClick={close}/></header>
      <div key={id} className="pref-body">{id && id !== "about" && id !== "plugins" && <div className="pref-scope" data-local={!!scoped}><Icon name={scoped ? "vault" : "settings"} size={13}/>
        <span>{scoped ? <>Kept with the <bdi><b>{vault.name}</b></bdi> vault. Other vaults have their own.</> : "Applies to the app, whichever vault is open."}</span></div>}
        {id && body()}</div></div></div>
  </Dialog>;
}

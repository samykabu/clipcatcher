import { useState } from "react";
import { agents, categories, type AgentAccess, type AgentKey, type Category, type VaultSummary } from "../../api/index";
import { ask, Button, confirm, Dialog, Icon, Labeled, Switch, toast } from "../../ui/index";
import { KeyForm } from "./AgentKeyForm";
import { reachOf } from "./agentScope";
import { problem, Row, useAction, useLoad } from "./shared";

export function Categories({ vaultId }: { vaultId: string }) {
  const data = useLoad(() => categories.categoriesList({ vaultId }));
  const [remove, select] = useState<Category>();
  const { busy, run } = useAction();
  function edit(c?: Category) {
    run(async () => {
      const name = await ask({ title: c ? "Rename category" : "New category", label: "Category name", initial: c?.name, action: c ? "Rename" : "Create" });
      if (!name) return;
      if (c) await categories.categoryRename({ vaultId, id: c.id, name });
      else await categories.categoryAdd({ vaultId, name });
      data.reload();
    });
  }
  if (!data.value) return data.pending;
  return <>
    <Row title="Categories" hint="Shared by clips and feeds in this vault."><Button disabled={busy} icon="plus" onClick={() => edit()}>New category</Button></Row>
    {data.value.map(c => <Row key={c.id} title={c.name} hint={c.clips + " clips · " + c.feeds + " feeds · " + c.unread + " unread"}>
      <Button disabled={busy} onClick={() => edit(c)}>Rename</Button>
      {data.value!.length > 1 && <Button kind="danger" onClick={() => select(c)}>Delete</Button>}</Row>)}
    {remove && <Dialog title="Delete category?" onClose={() => select(undefined)}>
      <form className="pref-stack" onSubmit={event => {
        event.preventDefault();
        const moveFeedsTo = event.currentTarget.querySelector("select")!.value;
        run(async () => {
          data.set(await categories.categoryDelete({ vaultId, id: remove.id, moveFeedsTo }));
          select(undefined);
        });
      }}><p>Remove <bdi>{remove.name}</bdi> from the list of categories.</p>
        <Labeled label="Move its feeds to"><select className="input" dir="auto">{data.value.filter(c => c.id !== remove.id).map(c =>
          <option dir="auto" key={c.id} value={c.id}>{c.name}</option>)}</select></Labeled>
        <Button submit disabled={busy} kind="danger">Delete category</Button></form></Dialog>}
  </>;
}

/** "Tech, Private and Notes", each name in its own direction. */
function Names({ names }: { names: string[] }) {
  return <>{names.map((name, i) => <span key={name}>{i ? (i === names.length - 1 ? " and " : ", ") : ""}<bdi>{name}</bdi></span>)}</>;
}

/** One key of the list: what it may do and where in the open vault, then what is in the way or when it was last used. */
function KeyRow({ k, access, listed, vault, edit, revoke }: {
  k: AgentKey; access: AgentAccess; listed: VaultSummary[]; vault: VaultSummary; edit: () => void; revoke: () => void;
}) {
  const reach = reachOf(k, access.folders);
  const others = listed.filter(v => k.vaults.includes(v.id));
  return <div className="pref-row pref-keyrow">
    <span className="pref-symbol"><Icon name="agent" size={20}/></span>
    <div className="grow"><b dir="auto">{k.name}</b>
      <div className="pref-reach">{reach.kind === "feeds" ? reach.acts
        : reach.kind === "none" ? <>{k.acts.includes("manage_feeds") && "Manage feeds. "}Reaches no folders in <bdi>{vault.name}</bdi></>
        : reach.kind === "all" ? reach.acts + " in all folders"
        : <>{reach.acts} in {reach.names.map((name, i) => <span key={name}>{i ? ", " : ""}<bdi>{name}</bdi></span>)}
          {reach.more > 0 && " and " + reach.more + " more"}
          {reach.memory && (!reach.names.length ? "Memory" : reach.more ? ", and Memory" : " and Memory")}</>}</div>
      <div className="muted">{reach.locked.length || reach.left.length ? <>
        {reach.locked.length > 0 && <><Names names={reach.locked}/>{reach.locked.length > 1 ? " are" : " is"} locked, so not reachable now{reach.left.length > 0 && ". "}</>}
        {reach.left.length > 0 && <><Names names={reach.left}/>{reach.left.length > 1 ? " are protected now, so they left this key." : " is protected now, so it left this key."}</>}
      </> : <>••••{k.hint} · Last used {k.lastUsedAt ? new Date(k.lastUsedAt * 1000).toLocaleDateString() : "never"}</>}</div>
      {others.length > 1 && <div className="muted">Vaults: {others.map((v, i) => <span key={v.id}>{i ? ", " : ""}<bdi>{v.name}</bdi></span>)}</div>}
    </div>
    <div className="pref-actions"><Button size="sm" aria-label={"Edit " + k.name} onClick={edit}>Edit</Button>
      <Button size="sm" kind="danger" aria-label={"Revoke " + k.name} onClick={revoke}>Revoke</Button></div>
  </div>;
}

export function Agents({ listed, vault }: { listed: VaultSummary[]; vault: VaultSummary }) {
  const data = useLoad(agents.agentsGet);
  const [form, edit] = useState<AgentKey | "new">();
  const a = data.value;
  if (!a) return data.pending;
  async function revoke(k: AgentKey) {
    if (!await confirm({ title: "Revoke key?", body: <><bdi>{k.name}</bdi> will lose access immediately.</>, action: "Revoke", danger: true })) return;
    const { access, undo } = await agents.agentKeyRemove({ id: k.id });
    data.set(access);
    toast("Key revoked.", undo ? { undo: () => void agents.agentKeyRemoveUndo({ token: undo.token }).then(data.set, problem) } : {});
  }
  return <>
    <p>Agents can reach only the open, unlocked vault, currently <bdi>{vault.name}</bdi>. The MCP server listens only on this computer.</p>
    <Row title="Let agents connect" hint={a.problem || (a.running ? "Running. Tools with a key can connect." : "Stopped.")}>
      <Switch label="Let agents connect" on={a.enabled} onChange={enabled => void agents.agentsSet({ enabled }).then(data.set, problem)}/></Row>
    <Row title="Server address" hint={<code>{a.address}</code>}>
      <Button onClick={() => void navigator.clipboard.writeText(a.address).then(() => toast("Address copied."), problem)}>Copy address</Button>
      <Button onClick={() => void ask({ title: "Change port", label: "Port", action: "Save", initial: String(a.port),
        check: n => /^\d+$/.test(n) && +n >= 1024 && +n <= 65535 ? null : "Choose a port from 1024 to 65535." })
        .then(async n => { if (n) data.set(await agents.agentsSet({ port: +n })); }).catch(problem)}>Change port</Button></Row>
    <Row title="Keys" hint="Give each tool its own key."><Button kind="primary" icon="plus" onClick={() => edit("new")}>New key</Button></Row>
    {!a.keys.length && <p>No keys. Nothing can connect.</p>}
    {a.keys.map(k => <KeyRow key={k.id} k={k} access={a} listed={listed} vault={vault} edit={() => edit(k)} revoke={() => void revoke(k).catch(problem)}/>)}
    <Row title="Connect an editor" hint="Open its add-server link, then supply your key.">
      {(["vscode","vscode_insiders"] as const).map(client => <Button key={client} onClick={() => void agents.agentClientSetup({ client }).catch(problem)}>
        {client === "vscode" ? "VS Code" : "VS Code Insiders"}</Button>)}</Row>
    {form && <KeyForm initial={form === "new" ? undefined : form} access={a} listed={listed} close={() => edit(undefined)} fresh={data.set}/>}
  </>;
}

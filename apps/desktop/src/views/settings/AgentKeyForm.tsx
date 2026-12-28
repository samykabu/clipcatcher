// The form of one AI key: what it may do, in which vaults, and which folders of each it reaches.
import { useId, useState, type ReactNode } from "react";
import { agents, isCommandError, errorText, type AgentAccess, type AgentAct, type AgentFolders, type AgentKey, type VaultSummary } from "../../api/index";
import { Button, Dialog, Icon, Labeled } from "../../ui/index";
import {
  NOTHING, choicesOf, coveredBy, folderRows, keepTicks, reachesNothing, scopeInputs, tick, worksOnClips,
  type Choices, type VaultChoice,
} from "./agentScope";
import { toggle, useAction } from "./shared";

export const permissions: Record<AgentAct, string> = { read_clips: "Read clips", search: "Search", save_clips: "Save clips", manage_feeds: "Manage feeds" };

const PROTECTED = "Protected. Works only while you have it unlocked.";

/** A checkbox with its words beside it, a small text under them and, for a protected folder, a padlock. */
function Tick({ label, shown, on, onChange, disabled, note, lock, depth = 0 }: {
  label: string; shown?: ReactNode; on: boolean; onChange: (on: boolean) => void; disabled?: boolean; note?: ReactNode; lock?: boolean; depth?: number;
}) {
  const id = useId();
  return <label className="pref-opt" style={depth ? { paddingInlineStart: depth * 20 } : undefined}>
    <button type="button" className="chk" role="checkbox" aria-checked={on} aria-label={label} aria-describedby={note ? id : undefined}
      disabled={disabled} onClick={() => onChange(!on)}><Icon name="check" size={12}/></button>
    <span className="grow"><bdi>{shown ?? label}</bdi>{note && <small id={id}>{note}</small>}</span>
    {lock && <Icon name="lock" size={14}/>}
  </label>;
}

/** One radio of a group, with a small text under its label. */
function Choice({ group, label, note, on, onChange, more }: {
  group: string; label: string; note: string; on: boolean; onChange: () => void; more?: string;
}) {
  const id = useId();
  return <div className="pref-opt">
    <input type="radio" id={id} name={group} checked={on} onChange={onChange} aria-describedby={id + "n" + (more ? " " + more : "")}/>
    <span className="grow"><label htmlFor={id}>{label}</label><small id={id + "n"}>{note}</small></span>
  </div>;
}

/** "In <vault>": all folders or only some, and for the open vault the folders and Memory. */
function VaultScope({ vault, choice, change, folders, stored }: {
  vault: VaultSummary; choice: VaultChoice; change: (next: Partial<VaultChoice>) => void;
  /** The folders, when this is the open vault. */ folders: AgentFolders | null;
  /** What the key has in this vault now. */ stored?: AgentKey["scopes"][number];
}) {
  const id = useId();
  const rows = folders ? folderRows(folders.items) : [];
  const left = stored?.folders?.filter(folder => folder.left).map(folder => folder.path) ?? [];
  const gone = folders ? stored?.gone ?? 0 : 0;
  return <fieldset className="pref-set">
    <legend>In <bdi>{vault.name}</bdi></legend>
    <div role="radiogroup" aria-label={"Folders in " + vault.name}>
      <Choice group={id} label="All folders" note="Protected folders are left out." on={choice.mode === "all"} onChange={() => change({ mode: "all" })}/>
      <Choice group={id} label="Only these folders" note="Folders inside them are included." on={choice.mode === "only"} onChange={() => change({ mode: "only" })}
        more={!folders && choice.mode === "only" ? id + "o" : undefined}/>
    </div>
    {choice.mode === "only" && (folders
      ? <div className="pref-folders" role="group" aria-label={"Folders of " + vault.name}>
        {!rows.length && <p className="pref-small">This vault has no folders yet.</p>}
        {rows.map(row => {
          const around = coveredBy(rows, choice.ticked, row);
          const on = !!around || choice.ticked.includes(row.path);
          const guarded = row.protection !== "normal";
          const note = around ? <>Included with <bdi>{around}</bdi>.</>
            : !on && left.includes(row.path) ? "Protected after you chose it. Tick it to add it again."
            : guarded ? PROTECTED : undefined;
          return <Tick key={row.path} label={row.path} shown={row.name} depth={row.depth} on={on} disabled={!!around} lock={guarded} note={note}
            onChange={next => change({ ticked: tick(rows, choice.ticked, row.path, next) })}/>;
        })}
      </div>
      : <p className="pref-small pref-in" id={id + "o"}>Open <bdi>{vault.name}</bdi> to choose its folders.
        {choice.chosen > 0 && (choice.chosen === 1 ? " 1 folder is already chosen." : " " + choice.chosen + " folders are already chosen.")}</p>)}
    {gone > 0 && <p className="pref-small">{gone === 1 ? "1 folder this key named no longer exists." : gone + " folders this key named no longer exist."}</p>}
    {folders && <Tick label="Memory" on={choice.memory} onChange={memory => change({ memory })} lock={folders.memory !== "normal"}
      note={"Notes that AI tools keep for later, in Clips/Memory. Every key with this shares them." + (folders.memory !== "normal" ? " " + PROTECTED : "")}/>}
  </fieldset>;
}

export function KeyForm({ initial, access, listed, close, fresh }: {
  initial?: AgentKey; access: AgentAccess; listed: VaultSummary[]; close: () => void;
  /** The keys and folders as the hub has them now, after a change or after they were read again. */
  fresh: (access: AgentAccess) => void;
}) {
  const [key, setKey] = useState(initial);
  const [folders, setFolders] = useState(access.folders);
  const [name, rename] = useState(initial?.name ?? "");
  const [acts, allow] = useState<AgentAct[]>(initial?.acts ?? []);
  const [vaults, choose] = useState(initial?.vaults ?? listed.filter(v => v.open).map(v => v.id));
  const [choices, setChoices] = useState<Choices>(() => choicesOf(initial, access.folders));
  const [secret, show] = useState("");
  const [changed, warn] = useState("");
  const { run, busy } = useAction();
  const why = useId();
  const openId = folders?.vaultId;
  const change = (vaultId: string, next: Partial<VaultChoice>) => setChoices(all => ({ ...all, [vaultId]: { ...(all[vaultId] ?? NOTHING), ...next } }));
  const empty = worksOnClips(acts) && vaults.length > 0 && reachesNothing(vaults, choices, folders);
  const shown = [...listed.filter(v => v.id === openId), ...listed.filter(v => v.id !== openId)].filter(v => vaults.includes(v.id));

  /** A folder was protected, locked or unlocked while the form was open: nothing was saved, so show it as it is now. */
  async function again(message: string) {
    const now = await agents.agentsGet();
    const before = folders;
    fresh(now);
    setFolders(now.folders);
    if (key) setKey(now.keys.find(other => other.id === key.id) ?? key);
    setChoices(all => Object.fromEntries(Object.entries(all).map(([vaultId, choice]) =>
      [vaultId, vaultId === now.folders?.vaultId ? { ...choice, ticked: keepTicks(choice.ticked, before, now.folders) } : { ...choice, ticked: [] }])));
    warn(message);
  }

  return <Dialog title={secret ? "Save your key" : initial ? "Edit key" : "New key"} onClose={() => { if (!busy) close(); }}>
    {secret ? <div className="pref-stack"><p>This key is shown once. Save it in a password manager.</p>
      <input className="input" aria-label="Agent key" autoComplete="off" spellCheck={false} readOnly value={secret} onFocus={e => e.target.select()}/>
      <Button onClick={close}>Done</Button></div>
      : <form className="pref-stack pref-keyform" autoComplete="off" onSubmit={e => {
        e.preventDefault();
        if (empty) return;
        run(async () => {
          const scopes = scopeInputs(vaults, choices, folders);
          try {
            if (key) { fresh(await agents.agentKeyChange({ id: key.id, acts, vaults, scopes })); close(); }
            else { show((await agents.agentKeyAdd({ name, acts, vaults, scopes })).secret); fresh(await agents.agentsGet()); }
          } catch (error) {
            if (!isCommandError(error) || error.code !== "stale") throw error;
            await again(errorText(error));
          }
        });
      }}>
        <Labeled label="Name"><input className="input" dir="auto" value={name} readOnly={!!initial} onChange={e => rename(e.target.value)}/></Labeled>
        <fieldset className="pref-set"><legend>It may</legend><div className="pref-two">
          {(Object.keys(permissions) as AgentAct[]).map(act =>
            <Tick key={act} label={permissions[act]} on={acts.includes(act)} onChange={() => allow(toggle(acts, act))}/>)}</div></fieldset>
        {(listed.length > 1 || vaults.some(id => id !== listed[0]?.id) || !vaults.length) && <fieldset className="pref-set"><legend>In these vaults</legend>
          {listed.map(v => <Tick key={v.id} label={v.name} on={vaults.includes(v.id)} onChange={() => choose(toggle(vaults, v.id))}/>)}</fieldset>}
        {shown.map(v => <VaultScope key={v.id} vault={v} choice={choices[v.id] ?? NOTHING} change={next => change(v.id, next)}
          folders={v.id === openId ? folders : null} stored={key?.scopes.find(scope => scope.vaultId === v.id)}/>)}
        {changed && <p className="pref-small pref-bad" role="alert">{changed}</p>}
        {empty && <p className="pref-small" id={why} role="status">Choose at least one folder, Memory, or All folders.</p>}
        <Button kind="primary" submit aria-describedby={empty ? why : undefined}
          disabled={busy || empty || !name.trim() || !acts.length || !vaults.length}>{initial ? "Save changes" : "Create key"}</Button>
        <p className="pref-small">Existing keys keep all normal folders. A folder you protect later leaves every key until you add it.</p>
      </form>}
  </Dialog>;
}

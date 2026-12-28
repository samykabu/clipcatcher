import { useEffect, useRef, useState } from "react";
import { app, folders, encryption as api, errorText, pages, type EncryptCheck, type Job, type MigrationFile,
  type MigrationIssue, type MigrationOutcome, type MigrationResult, type Pager, type PlanFile, type PlanGroup, type SkipReason, type VaultSummary } from "../../api/index";
import { Button, Checkbox, confirm, Dialog, InfiniteList, Segmented, toast, workTitle, workWords } from "../../ui/index";
import { shell } from "../../shell/index";
import { Row, toggle, useAction, useEvent, useLoad } from "../settings/shared";
import { Password, Recovery, visible } from "./Secrets";
import { formatSize } from "../../format";
import { watchWork } from "./work";

const words = (code: string) => code.replaceAll("_", " ");
const reasons: Record<SkipReason, string> = {
  shared_picture: "A readable copy remains for notes outside this conversion.",
  in_use: "In use by another program. Close that program.", changed_during: "The file changed. Finish editing first.",
  online_only: "Only online. Download this file first.", unreadable: "Check that this file can be read.",
  too_long: "Shorten the path.", left_by_choice: "Left out by choice.", not_ours: "Another app’s note.",
  no_clip_id: "Listed with your clips, but it has no clip ID: ClipCatcher did not make it. It stays readable.",
  not_text: "Not UTF-8 text. Left as it is.", too_large: "Larger than 64 MB. Left as it is.",
  link: "A link to another folder. Never followed.", unfinished: "Left over from a save that did not finish.",
  misplaced: "An encrypted file in ClipCatcher’s own folder, where no note belongs.", read_only: "Read-only.",
};
// What stands in the way, and what to do about it.
const blocking: Partial<Record<SkipReason, string>> = {
  in_use: "In use by another program, so ClipCatcher cannot tell whether it is one of your clips. Close that program.",
  unreadable: "It cannot be read, so ClipCatcher cannot tell whether it is one of your clips. Check that it opens, or move it out of the clips folder.",
  read_only: "Read-only, so its encrypted version cannot take its place. Allow changes in the file’s properties.",
  unfinished: "Left over from a save that did not finish. Save that clip again, or move this file out of the vault.",
};
const issues: Record<MigrationIssue, string> = {
  low_space: "There is not enough free space on this disk. Free some space, then check again.",
  open_recovery_records: "A save in this vault did not finish, or a clip is still waiting to be filed. Finish that first, then check again.",
  scan_problems: "", read_only: "",
  online_only_files: "Some files are only online. They are left as they are: download them first to include them. Until then the pictures in your clips stay readable too.",
  synced_folder: "This folder is synced. Check its version history afterward: older readable copies can remain there.",
  unread_notes: "Some notes of other programs could not be read. They are left as they are, and the pictures in your clips stay readable too, in case those notes show them.",
};
const outcomes: Record<MigrationOutcome, string> = { converted: "converted", failed: "failed", skipped: "left as they are" };
const count = (n: number, one: string, many: string) => n === 1 ? "One " + one : n + " " + many;

function FileList<T extends PlanFile | MigrationFile>({ pager, group, include, select, retry }: {
  pager: Pager<T>; group: string; include?: string[]; select?: (path: string) => void; retry?: (path: string) => void;
}) {
  const [error, fail] = useState("");
  const [, redraw] = useState(0);
  async function more() {
    fail("");
    try { await pager.more(); redraw(n => n + 1); } catch (e) { fail(errorText(e)); }
  }
  const first = useLoad(async () => { if (!pager.items.length) await pager.more(); return true; });
  if (!first.value) return first.pending;
  if (!pager.total) return <p>No files in this group.</p>;
  return <div className="pref-files"><InfiniteList keepKey={group} shown={pager.items.length} total={pager.total} noun="files" onMore={more} problem={error}>
    {pager.items.map((file, i) => <div data-idx={i} tabIndex={-1} key={file.path} className="pref-file">
      {"group" in file && file.group === "uncertain" ? <Checkbox visible label={file.path} on={!!include?.includes(file.path)} onChange={() => select?.(file.path)}/>
        : <div className="grow"><bdi>{file.path}</bdi>{"reason" in file && file.reason && <div className="muted">{reasons[file.reason]}</div>}</div>}
      {retry && "outcome" in file && file.outcome === "failed" &&
        <Button size="sm" onClick={() => retry(file.path)}>Try again</Button>}
    </div>)}</InfiniteList></div>;
}

function Plan({ vaultId, name, check, next, exit, again }: {
  vaultId: string; name: string; check: EncryptCheck; next: (paths: string[]) => void; exit: () => void; again: () => void;
}) {
  const [group, choose] = useState<PlanGroup>("will_encrypt");
  const [include, set] = useState<string[]>([]);
  const cache = useRef<Partial<Record<PlanGroup, Pager<PlanFile>>>>({});
  const pager = cache.current[group] ??= pages(cursor => api.encryptPlan({ vaultId, group, cursor }));
  const blocked = check.blocked.length > 0 || check.issues.some(code => !["synced_folder", "online_only_files", "unread_notes"].includes(code));
  const stopping = check.blocked.length + check.blockedMore;
  return <>
    <p>This changes the files already in <bdi>{name}</bdi>. Nothing starts until you confirm on the last page.</p>
    <dl className="pref-facts">
      <dt>Encrypted</dt><dd>The text of clips and of notes you wrote here, their properties, {check.pictures} pictures and the list of feeds.</dd>
      <dt>Still readable</dt><dd>{visible} Notes that ClipCatcher did not make are left untouched. PDFs and exports are not encrypted.</dd>
      <dt>What it is for</dt><dd>It protects the files if the disk, the folder or a synced copy gets into other hands. It does not protect against a program running on this computer while the vault is unlocked.</dd>
      <dt>What changes for you</dt><dd>Other editors can no longer read these files. “Export as plain Markdown” gives you plain files again whenever you want.</dd>
    </dl>
    <Row title="Before you start" hint="Close other editors and pause sync. Make a backup and keep it somewhere safe. Older plain copies can remain in backups and sync history.">
      <span>{formatSize(check.bytes, "up")} needed · {formatSize(check.freeBytes, "down")} free</span></Row>
    {stopping > 0 && <div role="alert" className="pref-stack">
      <p>{count(stopping, "file stands", "files stand")} in the way. Nothing has been changed.</p>
      {check.blocked.map(file => <div key={file.path} className="pref-file"><div className="grow"><bdi>{file.path}</bdi>
        <div className="muted">{blocking[file.reason] ?? reasons[file.reason]}</div></div></div>)}
      {check.blockedMore > 0 && <p>and {check.blockedMore} more</p>}
    </div>}
    {check.issues.filter(code => issues[code]).map(code => <p role="alert" key={code}>{issues[code]}</p>)}
    {check.plainInClips > 0 && <p>{count(check.plainInClips, "note in the clips folder has", "notes in the clips folder have")} no clip ID. ClipCatcher lists {check.plainInClips === 1 ? "it" : "them"} with your clips but did not make {check.plainInClips === 1 ? "it" : "them"}, so {check.plainInClips === 1 ? "it stays" : "they stay"} readable. See the top of “Leave”.</p>}
    <p>Choose any uncertain files to include. Unchecked files stay plain.</p>
    <Segmented label="File plan" value={group} onChange={choose} options={[
      { id: "will_encrypt", label: "Encrypt " + check.willEncrypt }, { id: "uncertain", label: "Review " + check.uncertain },
      { id: "untouched", label: "Leave " + check.untouched }]}/>
    <FileList key={group} pager={pager} group={vaultId + group} include={include} select={path => set(toggle(include, path))}/>
    <div className="pref-foot"><Button kind="quiet" onClick={exit}>Not now</Button><span className="grow"/>
      {blocked && <Button onClick={again}>Check again</Button>}<Button kind="primary" disabled={blocked} onClick={() => next(include)}>Continue</Button></div>
  </>;
}

type FileResult = Pick<MigrationResult, "converted" | "failed" | "skipped" | "attention" | "kind" | "leftovers" | "folder" | "finishedAt">;
export function Result({ result, vaultId, done, retry, path, headingRef }: {
  headingRef?: (el: HTMLHeadingElement | null) => void;
  path?: string; result: FileResult; vaultId: string; done: () => void; retry?: (path: string) => Promise<void>;
}) {
  const [group, choose] = useState<MigrationOutcome>(result.failed ? "failed" : result.attention ? "skipped" : "converted");
  const cache = useRef<Partial<Record<MigrationOutcome, Pager<MigrationFile>>>>({});
  const pager = cache.current[group] ??= pages(cursor => path ? folders.folderJobFiles({ vaultId, path, group, cursor }) : api.migrationFiles({ vaultId, outcome: group, cursor }));
  const { run, busy } = useAction();
  return <>
    <h3 ref={headingRef} tabIndex={-1}>{result.failed ? "Some files failed" : path && result.kind === "decrypt" ? "Protection removed." : { encrypt: "Encryption complete", decrypt: "Decryption complete", rekey: "Re-encryption complete", export_plain: "Export complete" }[result.kind]}</h3>
    {!path && <FolderKeys vaultId={vaultId}/>}
    {result.folder && <p>Unencrypted copy in <bdi>{result.folder}</bdi></p>}
    {result.failed > 0 && <p role="alert">{count(result.failed, "file", "files")} could not be converted and {result.failed === 1 ? "is" : "are"} unchanged. Check before relying on this result.</p>}
    {result.attention > 0 && <p>{count(result.attention, "file that could be yours was", "files that could be yours were")} left as {result.attention === 1 ? "it is" : "they are"}. See the top of “left as they are” for the reason.</p>}
    {result.leftovers.length > 0 && <p>Check for plain copies in {result.leftovers.map(words).join(", ")}.</p>}
    <Segmented label="Results" value={group} onChange={choose} options={([
      "converted", "failed", "skipped"] as const).map(id => ({ id, label: result[id] + " " + outcomes[id] }))}/>
    <FileList key={group} group={vaultId + result.finishedAt + group} pager={pager}
      retry={retry && (path => run(() => retry(path)))}/>
    {result.failed && !path ? <Button disabled={busy} onClick={done}>Close for now</Button>
      : <Button disabled={busy} kind="primary" onClick={() => run(async () => { if (!path) await api.migrationDismiss({ vaultId }); done(); })}>Done</Button>}
  </>;
}

export type Operation = "encrypt" | "export_plain" | "decrypt" | "rekey" | "status";

export function Migration({ vault, operation, close, hello }: {
  vault: VaultSummary; operation: Operation; close: () => void; hello: boolean;
}) {
  const vaultId = vault.id;
  const status = useLoad(() => api.encryptionStatus({ vaultId }));
  const blockingFolder = useLoad(async () => {
    if (operation === "status") return null;
    const tree = await folders.foldersTree({ vaultId });
    for (const f of tree.folders) {
      if (f.protection === "converting" || (f.protection === "locked" && (await folders.folderProtectionStatus({ vaultId, path: f.path })).job)) return f.path;
    }
    return null;
  }, vaultId);
  const plan = useLoad(() => operation === "encrypt" ? api.encryptCheck({ vaultId }) : Promise.resolve(null));
  const [include, set] = useState<string[]>();
  const [round, checked] = useState(0);
  const [key, show] = useState("");
  const [saving, pending] = useState(false);
  const [ready, prepared] = useState(vault.encryption !== "none");
  const [job, started] = useState<Job>();
  const { busy, run } = useAction();
  // While this window is open it shows progress and the result itself: no end message beside it.
  useEffect(() => watchWork(), []);
  const progress = job ?? status.value?.job;
  const result = status.value?.lastResult;
  // A job is heard of twice: in the answer to the command that started or changed it, and in events. Either
  // can be the later one. Both come through here, so a job that has ended is never shown as running again:
  // its end reads the status, which holds the result and a new recovery key.
  const ended = useRef(new Set<string>());
  const take = (update: Job) => {
    if (["failed", "done", "cancelled"].includes(update.phase)) ended.current.add(update.id);
    if (ended.current.has(update.id)) {
      started(undefined);
      status.set(undefined);
      status.reload();
    } else started(update);
  };
  useEvent("job-changed", ({ job: update }) => {
    if (update.vaultId !== vaultId || !["encrypt", "decrypt", "rekey", "export_plain"].includes(update.kind)) return;
    if (update.error && !ended.current.has(update.id)) toast(update.error.message, { bad: true });
    take(update);
  });
  const incoming = !progress && result?.recoveryKey;
  const title = key || incoming ? "Save the recovery key" : progress ? workTitle(progress, vault.name)
    : result ? "File results" : operation === "encrypt" ? "Encrypt existing files" : operation === "export_plain" ? "Export as plain Markdown"
    : operation === "decrypt" ? "Remove encryption" : operation === "rekey" ? "Re-encrypt everything" : "File activity";
  function dismiss() {
    if (key || incoming || busy || saving) return;
    close();
  }
  const exit = <Button kind="quiet" onClick={dismiss}>Not now</Button>;
  const body = !status.value ? status.pending : key || incoming ?
    <Recovery secret={key || incoming || ""} vaultId={vaultId} done={() => {
      show("");
      if (result) status.set({ ...status.value!, lastResult: { ...result, recoveryKey: null } });
      prepared(true);
    }}/> : progress ? <>
      <FileProgress progress={progress}/>
      <div className="pref-foot"><Button onClick={close}>Close</Button>
        {(progress.canPause || progress.phase === "paused") && <Button disabled={busy} kind="primary" onClick={() => run(async () => {
          take(await (progress.phase === "paused" ? api.jobResume : api.jobPause)({ jobId: progress.id }));
        })}>{progress.phase === "paused" ? "Resume" : "Pause"}</Button>}</div></>
    : result ? <Result vaultId={vaultId} result={result} done={close} retry={async path => {
      // Rust resumes the same job id, even after its previous "done" event.
      ended.current.clear();
      take(await api.migrationRetry({ vaultId, paths: [path] }));
    }}/>
    : blockingFolder.value === undefined ? blockingFolder.pending
    : blockingFolder.value ? <p role="alert">Finish converting {blockingFolder.value} first. Open its Protection status to continue.</p>
    : operation !== "status" && shell.unsaved().length ? <p role="alert">Save or cancel your edits before changing or exporting files.</p>
    : operation === "encrypt" ? !plan.value ? plan.pending : !include ? <Plan key={round} vaultId={vaultId} name={vault.name} check={plan.value} next={set} exit={dismiss}
      again={() => { checked(n => n + 1); plan.set(undefined); plan.reload(); }}/>
      : !ready ? <Password next pending={pending} hello={hello} action="Set passphrase" submit={async (_, passphrase, hello) => {
        const made = await api.encryptionSetup({ vaultId, passphrase, hello });
        if (made.helloProblem) toast(made.helloProblem, { bad: true });
        show(made.recoveryKey);
      }}><Button onClick={() => set(undefined)}>Back</Button></Password>
      : <><p>This changes files in <bdi>{vault.name}</bdi>. The remaining files stay plain.</p>
        <div className="pref-foot">{exit}<Button disabled={busy} kind="primary" onClick={() => run(async () => take(await api.encryptStart({ vaultId, include })))}>
          Encrypt {plan.value.willEncrypt + include.length} {plan.value.willEncrypt + include.length === 1 ? "file" : "files"} now</Button></div></>
    : operation === "export_plain" ? <><p>Anyone with the copy can read it. Choose an empty folder outside this vault.</p>
      <div className="pref-foot"><Button kind="quiet" onClick={dismiss}>Not now</Button><span className="grow"/><Button disabled={busy} kind="primary" onClick={() => run(async () => {
        const { path } = await app.appPickFolder({ title: "Choose an empty folder outside the vault" });
        if (!path) return;
        const normalize = (s: string) => s.replaceAll("/", "\\").replace(/\\+$/, "").toLowerCase() + "\\";
        if (normalize(path).startsWith(normalize(vault.path))) return void toast("Choose a folder outside the vault.", { bad: true });
        if (await confirm({ title: "Write an unencrypted copy?", body: <bdi>{path}</bdi>, action: "Export" }))
          take(await api.exportPlainStart({ vaultId, folder: path }));
      })}>Choose folder</Button></div></>
    : operation === "status" ? <p>No file work in progress.</p>
    : <><p>{operation === "decrypt" ? "Replace encrypted files with readable Markdown in this vault. Anyone with access to the folder can read them."
      : "Every file will be encrypted again with a new key. Save the new recovery key when it finishes."}</p>
      <Password current next={operation === "rekey"} hello={vault.hello} action={title}
        submit={async (current, next) => take(await (operation === "decrypt"
          ? api.decryptStart({ vaultId, current }) : api.rekeyStart({ vaultId, current, next })))}/></>;
  return <Dialog width={600} title={title} hideTitle={!!(key || incoming || saving)} onClose={dismiss}>
    <div className="pref-stack">{(key || incoming) && <h2>{title}</h2>}{body}
      {operation === "rekey" && status.value && !progress && !key && !incoming && <p className="muted">You choose a new passphrase and get a new recovery key. After this only the new ones open the vault, also after a restart, and Windows Hello must be turned on again.</p>}</div></Dialog>;
}

export function FolderKeys({ vaultId }: { vaultId: string }) {
  const tree = useLoad(() => folders.foldersTree({ vaultId }), vaultId);
  useEvent("vault-data-changed", e => { if (e.vaultId === vaultId && e.kinds.includes("folders")) tree.reload(); });
  return <>{tree.value?.folders.filter(f => f.protection).map(f => <p key={f.path}>
    <bdi>{f.path}</bdi> keeps its own key.{f.protection === "converting" && " Finish this folder first before changing vault encryption."}
  </p>)}</>;
}

export function FileProgress({ progress }: { progress: Job }) {
  const folder = progress.kind === "folder_protect" || progress.kind === "folder_unprotect";
  return <>
    <progress aria-label="File progress" value={progress.done} max={Math.max(1, progress.total)}/>
    <p role="status">{folder ? <>{progress.done} of {progress.total} files · {progress.phase}</> : workWords(progress).files}
      {!folder && progress.current && <> · <bdi>{progress.current}</bdi></>}</p>
    {(folder || progress.phase === "paused") && progress.error && <p role="alert">{progress.error.message}</p>}
  </>;
}

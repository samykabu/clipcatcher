// Editing a clip or a note with the note editor. The editor holds one text (properties, then Markdown);
// the title and the properties above it are read from that text and written back into it, so Visual and
// Markdown source always show the same thing. Saving checks that the file did not change meanwhile.
// While the edit is unsaved, that whole text is kept in the vault as a draft (draftKeeper.ts), written
// shortly after the typing stops; it goes when the person saves, drops the edit or keeps both.
import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import type { ReactNode } from "react";
import { clips, errorText, links as linksApi, listen, lock, toCommandError } from "../../api/index";
import type { ClipDocument, Revision } from "../../api/index";
import { NoteEditor } from "../../editor";
import type { NoteEditorHandle } from "../../editor";
import { addPending, registerCommand, runCommand, usePage, useUnsaved } from "../../shell/index";
import { Banner, Button, Icon, IconButton, confirm, openMenu, toast } from "../../ui/index";
import { failed, openClip, openOriginal } from "./actions";
import { resolveNote } from "./ClipPage";
import { draftKeeper } from "./draftKeeper.ts";
import { changeFrom, composeFile, parseFile } from "./fileText";
import { usePluginRunner } from "../plugins/places/index";
import { useContributions } from "./plugins";
import { Properties } from "./Properties";
import type { PropValues } from "./Properties";
import { ClipSide } from "./SidePanels";
import { refreshSession, touch, useAppSettings, useCategories, useVault } from "./vault";
import { folderLabel, headingLines, isWebAddress, pictureUrl, relativeLink } from "./words";

const toBase64 = (file: Blob) => new Promise<string>((resolve, reject) => {
  const reader = new FileReader();
  reader.onload = () => resolve(String(reader.result).replace(/^data:[^,]*,/, ""));
  reader.onerror = () => reject(reader.error);
  reader.readAsDataURL(file);
});
const sameRevision = (a: Revision, b: Revision) => a.contentHash === b.contentHash && a.sizeBytes === b.sizeBytes && a.modifiedMs === b.modifiedMs;
const draftName = () => typeof crypto.randomUUID === "function" ? crypto.randomUUID() : `${Date.now().toString(36)}-${Math.random().toString(36).slice(2)}`;

/**
 * One editor per clip in a window. A second one (the same clip in the other pane) would write over the
 * first one's draft, so the page that asks second stays on reading.
 */
const editors = new Map<string, object>();
export function claimEdit(key: string, owner: object): boolean {
  const holder = editors.get(key);
  if (holder && holder !== owner) return false;
  editors.set(key, owner);
  return true;
}
export function releaseEdit(key: string, owner: object): void { if (editors.get(key) === owner) editors.delete(key); }
/** Somebody in this window is editing this clip right now. */
export const isEdited = (key: string) => editors.has(key);

export function ClipEdit({ doc, crumb, onClose }: { doc: ClipDocument; place: "tab" | "peek"; crumb: ReactNode; /** Leaves the editor. */ onClose: () => void }) {
  const { vaultId, name: vaultName } = useVault();
  const vault = vaultId!;
  const [settings] = useAppSettings();
  const cats = useCategories();
  const offered = useContributions();
  const editor = useRef<NoteEditorHandle>(null);
  const id = doc.id;

  // The text the editor starts from: a kept draft wins over the file, with everything that was edited
  // (title, properties, body) and on the revision of the file it was made from.
  const [start] = useState(() => ({ fromDraft: !!doc.draft, draftId: doc.draft?.id ?? draftName(), base: doc.draft?.baseRevision ?? doc.revision,
    text: doc.draft?.text ?? composeFile(doc.properties, doc.properties.categoryId ? cats.name(doc.properties.categoryId) : "", doc.draft?.markdown ?? doc.markdown) }));
  const revision = useRef<Revision>(start.base);
  // A kept draft is unsaved work from the start, although the editor has not been touched yet.
  const keptDraft = useRef(start.fromDraft);
  const before = useRef(doc.properties);
  const [dirty, setDirty] = useState(start.fromDraft);
  const [saving, setSaving] = useState(false);
  // The file is no longer the one the kept edit started from: say so before anything is overwritten.
  const [conflict, setConflict] = useState<{ revision?: Revision; again?: boolean } | null>(() =>
    sameRevision(start.base, doc.revision) ? null : { revision: doc.revision });
  // Some disk notifications carry no revision. Pin one before offering replacement.
  useEffect(() => {
    if (!conflict || conflict.revision) return;
    let active = true;
    void clips.clipGet({ vaultId: vault, id }).then(file => {
      if (active) setConflict(old => old === conflict ? { ...old, revision: file.revision } : old);
    }, error => { if (active) toast(errorText(error), { bad: true }); });
    return () => { active = false; };
  }, [conflict, vault, id]);
  const [draftProblem, setDraftProblem] = useState(false);
  const [head, setHead] = useState(() => parseFile(start.text));
  const [attachments, setAttachments] = useState(doc.attachments);
  useUnsaved(dirty ? "Save or cancel your edit first." : null);

  /* ---------- the draft in the vault ---------- */
  const [keeper] = useState(() => draftKeeper<Revision>({
    id: start.draftId,
    stored: doc.draft?.text != null ? { text: doc.draft.text, markdown: doc.draft.markdown, baseRevision: start.base } : null,
    read: () => {
      const now = editor.current;
      if (!now) return undefined;
      if (!now.isDirty() && !keptDraft.current) return null;
      const text = now.getValue();
      // Properties that cannot be read are part of the edit too: the text is kept as it is.
      return { text, markdown: parseFile(text).markdown, baseRevision: revision.current };
    },
    keep: (draft) => lock.draftKeep({ vaultId: vault, id, ...draft }),
    // A vault that closed under the drop is no failure of the choice: the editor goes with the vault, and
    // the draft is decided when the clip is opened again.
    drop: (draft) => lock.draftDrop({ vaultId: vault, id, draft }).catch((reason: unknown) => { if (!["vault_locked", "vault_changed"].includes(toCommandError(reason).code)) throw reason; }),
    onProblem: setDraftProblem,
  }));
  useEffect(() => {
    keeper.start();
    const off = addPending(keeper);
    return () => { off(); keeper.stop(); };
  }, [keeper]);

  const readHead = useCallback(() => { const now = editor.current; if (now) setHead(parseFile(now.getProperties() + "\n")); }, []);
  const typed = head.typed;
  const title = typeof typed.title === "string" ? typed.title : before.current.title;
  const categoryName = typed.category === undefined ? (before.current.categoryId ? cats.name(before.current.categoryId) : "") : (typed.category as string | null) ?? "";
  const values: PropValues = {
    source: typed.source === undefined ? before.current.source : typed.source as string | null,
    author: typed.author === undefined ? before.current.author : typed.author as string | null,
    published: typed.published === undefined ? before.current.published : typed.published as string | null,
    saved: typed.saved === undefined ? before.current.saved : typed.saved as string | null,
    categoryId: categoryName ? cats.list.find((cat) => cat.name.toLowerCase() === categoryName.toLowerCase())?.id ?? null : null,
    tags: typed.tags === undefined ? before.current.tags : typed.tags as string[],
  };
  /** Writes the title and properties into the editor's text as one step. */
  const writeHead = (change: Partial<PropValues> & { title?: string; category?: string }) => {
    const now = editor.current;
    if (!now || head.problem) return;
    const next = { ...values, ...change };
    const text = composeFile({ title: change.title ?? title, source: next.source, author: next.author, published: next.published, saved: next.saved, categoryId: null, tags: next.tags, feedSource: null },
      change.category ?? (change.categoryId !== undefined ? (change.categoryId ? cats.name(change.categoryId) : "") : categoryName), "");
    now.setProperties(text.replace(/\r?\n$/, ""));
  };

  /* ---------- saving ---------- */
  const save = useCallback(async (options: { replace?: Revision; thenClose?: boolean } = {}): Promise<boolean> => {
    const now = editor.current;
    if (!now || saving) return false;
    // What is sent now is what this save is about. The person may type on while the hub writes.
    const sent = now.getValue();
    const parsed = parseFile(sent);
    if (parsed.problem) { toast(parsed.problem, { bad: true }); return false; }
    const { change, problem } = changeFrom(before.current, parsed.typed, (name) => { const hit = cats.list.find((cat) => cat.name.toLowerCase() === name.toLowerCase()); return hit ? hit.id : undefined; });
    if (problem) { toast(problem, { bad: true }); return false; }
    setSaving(true);
    try {
      const saved = await clips.clipSave({ vaultId: vault, id, expectedRevision: options.replace ?? revision.current, markdown: parsed.markdown, ...(Object.keys(change).length ? { properties: change } : {}), draft: start.draftId });
      revision.current = saved.revision;
      before.current = { ...before.current, ...change, title: change.title ?? before.current.title } as ClipDocument["properties"];
      // Only the text that was sent is saved. What was typed since is still unsaved, and stays guarded.
      keptDraft.current = false;
      now.markSaved(sent);
      const more = now.isDirty();
      setDirty(more); setConflict(null);
      // The draft of the saved text is done with; newer words are kept again, on the new revision.
      const settled = more ? keeper.flush() : keeper.acknowledge();
      touch("clips", "folders", "tags", "home");
      const told = saved.relinked ? `Saved. ${saved.relinked} ${saved.relinked === 1 ? "link" : "links"} in other clips now use the new title.` : "Saved.";
      toast(more ? told + " What you typed since is not saved yet." : told);
      if (options.thenClose && !more) void settled.then(() => setTimeout(onClose, 0));
      return true;
    } catch (reason) {
      const error = toCommandError(reason);
      if (error.code === "conflict") setConflict({
        again: !!options.replace, revision: error.detail?.kind === "conflict" ? error.detail.revision ?? undefined : undefined,
      });
      // The vault closed under the save. The text is not lost: the draft was written before it closed,
      // and is offered when the clip opens again.
      else if (error.code === "vault_locked" || error.code === "vault_changed") void refreshSession();
      else toast(errorText(error), { bad: true });
      return false;
    } finally { setSaving(false); }
  }, [saving, vault, id, cats.list, onClose, start.draftId, keeper]);
  const saveRef = useRef(save);
  saveRef.current = save;

  const replaceFile = async () => {
    const expected = conflict?.revision;
    if (expected && await confirm({ title: "Replace the file with my edit?", body: "This overwrites the version that triggered the warning. Choose Keep both to keep it.", action: "Replace the file", danger: true }))
      await saveRef.current({ replace: expected });
  };

  const close = async () => {
    if (dirty && !await confirm({ title: "Drop your changes?", body: "What you changed since the last save is lost.", action: "Drop changes", danger: true })) return;
    await leave();
  };
  /**
   * The person has decided about this edit: its draft goes, then the editor. A draft that could not be
   * dropped keeps the editor. `sent`: the decision was about this text only (Keep both made a copy of
   * it). The editor takes keys until it is gone, so the text is looked at again after the draft was
   * dropped and once more in the very turn that closes the editor: words typed meanwhile are in neither
   * file, so the editor stays, guarded, and they are kept as a draft at once.
   */
  const leave = async (sent?: string) => {
    if (!await keeper.acknowledge()) { toast("The kept edit could not be dropped. Nothing is lost; try again.", { bad: true }); return; }
    const newer = () => { const now = editor.current; return sent !== undefined && !!now && now.getValue() !== sent; };
    const stay = () => {
      keeper.start();
      keeper.changed();
      void keeper.flush();
      setDirty(true);
      toast("What you typed since is not in the copy. It is still unsaved here.");
    };
    if (newer()) { stay(); return; }
    // Nothing typed in the last moment before the editor goes makes a new draft.
    keeper.stop();
    keptDraft.current = false;
    // Other pages that show this clip read it again: the draft they knew of is decided.
    touch("clips");
    setDirty(false);
    // The frame asks the unsaved-work check with the latest value; give it a turn before leaving.
    setTimeout(() => { if (newer()) stay(); else onClose(); }, 0);
  };
  /** One copy per press, also when the button is pressed twice before the screen follows. */
  const copying = useRef(false);
  const keepBoth = async () => {
    const now = editor.current;
    if (!now || saving || copying.current) return;
    // As with Save: the copy is made of the text as it is now, whole, and only that text is done with.
    const sent = now.getValue();
    const parsed = parseFile(sent);
    if (parsed.problem) { toast(parsed.problem, { bad: true }); return; }
    const { change, problem } = changeFrom(before.current, parsed.typed, (name) => { const hit = cats.list.find((cat) => cat.name.toLowerCase() === name.toLowerCase()); return hit ? hit.id : undefined; });
    if (problem) { toast(problem, { bad: true }); return; }
    const mine = { ...before.current, ...change };
    copying.current = true;
    setSaving(true);
    try {
      const copy = await clips.clipCreate({ vaultId: vault, folder: doc.folder, title: `${mine.title} (my edit)`, markdown: parsed.markdown,
        properties: { tags: mine.tags, categoryId: mine.categoryId, source: mine.source, author: mine.author, published: mine.published, saved: mine.saved } });
      touch("clips", "folders", "home");
      const more = now.getValue() !== sent;
      toast(<>Kept both. Your edit is saved as <b dir="auto">{copy.properties.title}</b>.{more && " What you typed since is not in it and is still unsaved here."}</>, { action: ["Open it", () => openClip(copy.id)] });
      // Words typed while the copy was written are in neither file: the editor and its draft stay.
      if (!more) await leave(sent);
    } catch (error) { failed(error); }
    finally { copying.current = false; setSaving(false); }
  };

  // The keyboard goes straight into the text: E, then type.
  useEffect(() => { const frame = requestAnimationFrame(() => { if (!document.querySelector(".scrim, dialog[open]")) editor.current?.focus(); }); return () => cancelAnimationFrame(frame); }, []);

  /* ---------- what the hub tells while editing ---------- */
  useEffect(() => {
    let stops: (() => void)[] = [], closed = false;
    const keep = (stop: () => void) => { if (closed) stop(); else stops.push(stop); };
    listen("clip-changed-outside", (change) => { if (change.vaultId === vault && change.id === id) setConflict(old => old ?? {}); }).then(keep, () => {});
    return () => { closed = true; stops.forEach((stop) => stop()); };
  }, [vault, id]);

  /* ---------- what the editor asks of the app ---------- */
  const urls = useMemo(() => new Map(attachments.map(item => [item.target, item.url])), [attachments]);
  const pictures = useMemo(() => ({
    resolve: (target: string) => pictureUrl(urls, target),
    store: async (file: File) => {
      if (file.size > 8 * 1024 * 1024) { toast("A picture can be 8 MB at most.", { bad: true }); return null; }
      try {
        const added = await clips.clipPictureAdd({ vaultId: vault, id, name: file.name || "picture.png", data: await toBase64(file) });
        setAttachments((prior) => [...prior, added]);
        return { target: added.target, alt: "" };
      } catch (error) { failed(error); return null; }
    },
    pick: () => new Promise<{ target: string; alt?: string } | null>((resolve) => {
      const input = document.createElement("input");
      input.type = "file"; input.accept = "image/*";
      let done = false;
      const finish = (value: { target: string; alt?: string } | null) => { if (!done) { done = true; resolve(value); } };
      input.onchange = () => { const file = input.files?.[0]; if (file) void pictureStore.current(file).then(finish); else finish(null); };
      input.addEventListener("cancel", () => finish(null));
      input.click();
    }),
  }), [urls, vault, id]);
  const pictureStore = useRef(pictures.store);
  pictureStore.current = pictures.store;

  const findClips = useCallback(async (query: string, signal: AbortSignal) => {
    const found = await linksApi.clipTitles({ vaultId: vault, text: query, limit: 12 });
    if (signal.aborted) return [];
    return found.filter((ref) => ref.id !== id).map((ref) => ({ title: ref.title, detail: folderLabel(ref.folder), target: relativeLink(doc.relativePath, ref.relativePath) }));
  }, [vault, id, doc.relativePath]);
  const openLink = useCallback((target: string) => {
    if (isWebAddress(target)) { openOriginal(target); return; }
    resolveNote(vault, target, doc).then((found) => { if (found) openClip(found, { newTab: true }); else toast("No clip with that name yet."); }, failed);
  }, [vault, doc]);

  // Plugin commands of the editor go through the plugin part's runner: it asks for the permission, shows a
  // command's options and preview, and hands the result back to the editor.
  const runner = usePluginRunner(vault);
  const inEditor = doc.sealed ? [] : runner.editor.commands;
  const { lead } = usePage();
  useEffect(() => {
    if (!lead) return;
    const offs = offered.commandPalette.filter((item) => item.output === "edit" && inEditor.some((command) => command.id === item.pluginId + "." + item.command)).map((item) =>
      registerCommand({ id: `plugins.${item.pluginId}.${item.command}`, title: item.title, group: item.pluginName, run: () => editor.current?.run(item.pluginId + "." + item.command) }));
    return () => offs.forEach((off) => off());
  }, [lead, offered.commandPalette, inEditor]);

  /* ---------- the right sidebar while editing ---------- */
  const [lines, setLines] = useState<{ line: number; text: string; level: number }[]>([]);
  const [textNow, setTextNow] = useState(() => parseFile(start.text).markdown);
  const outlineTimer = useRef<ReturnType<typeof setTimeout>>();
  const readOutline = useCallback(() => {
    clearTimeout(outlineTimer.current);
    outlineTimer.current = setTimeout(() => { const now = editor.current; if (now) { const value = now.getValue(); setLines(headingLines(value)); setTextNow(parseFile(value).markdown); } }, 400);
  }, []);
  useEffect(() => { setLines(headingLines(start.text)); return () => clearTimeout(outlineTimer.current); }, [start.text]);
  const top = Math.min(6, ...lines.map((item) => item.level));

  const rtl = doc.rtl;
  return <div className="content lib editing">{crumb}
    {conflict && <Banner title={conflict.again ? "The file changed again. Your edit has not replaced it." : "This file changed somewhere else while you were editing"} actions={<><Button size="sm" kind="primary" disabled={saving} onClick={() => void keepBoth()}>Keep both</Button>
      <Button size="sm" onClick={() => void confirm({ title: "Use the file's version?", body: "Your edit is dropped and the clip is read again from the file.", action: "Use the file's version", danger: true })
        .then((yes) => { if (yes) void leave(); })}>Use the file's version</Button>
      <Button size="sm" disabled={saving || !conflict.revision} onClick={() => void replaceFile()}>Replace the file with my edit</Button></>}>
      Keep both saves your edit as a new note beside the file. Using the file drops your edit. Replacing it overwrites the file.</Banner>}
    {start.fromDraft && dirty && !conflict && <Banner icon="edit" title="This is your unsaved edit, as it was kept">Save it to put it in the file, or cancel to drop it.</Banner>}
    {head.problem && <Banner kind="bad" title="The properties at the top cannot be read">{head.problem} Fix them in Markdown source; until then nothing can be saved.</Banner>}
    <NoteEditor ref={editor} value={start.text} defaultMode={settings.editorStartsIn} slashMenu={settings.slashMenu} onDirtyChange={(now) => setDirty(now || keptDraft.current)} onDocChange={() => { readHead(); readOutline(); keeper.changed(); }}
      onSave={() => void saveRef.current()} pictures={pictures} findClips={findClips} openLink={openLink} {...(doc.sealed ? {} : runner.editor)}
      onManagePlugins={() => { runCommand("settings.plugins"); }}
      status={saving ? "Saving" : draftProblem && dirty ? "Edited, not saved. The draft could not be kept; trying again"
        // A kept edit is unsaved before a key is pressed; the editor alone would say "No changes yet".
        : keptDraft.current && dirty ? "Edited, not saved" : undefined}
      actions={<><span className="cfe-muted savein" data-tip={`Saved into the ${vaultName} vault${doc.encrypted ? ", encrypted" : ""}`}><Icon name="vault" size={13} /><bdi>{vaultName}</bdi></span>
        <IconButton icon="more" label="More editing options" aria-haspopup="menu" onClick={(event) => openMenu(event.currentTarget, [
          { label: "Copy Markdown", icon: "copy", run: () => { const now = editor.current; if (!now) return;
            navigator.clipboard.writeText(parseFile(now.getValue()).markdown).then(() => toast("Copied the note as Markdown."), () => toast("The clipboard is not available here.", { bad: true })); } },
          { label: "Properties: " + { open: "always open", closed: "always closed", left: "as I left them" }[settings.propertiesDefault], icon: "props", run: () => { runCommand("settings.editor"); } },
        ], { right: true, label: "More editing options" })} />
        <button type="button" className="cfe-btn cfe-sm" onClick={() => void close()}>{dirty ? "Cancel" : "Close"}</button>
        <button type="button" className="cfe-btn cfe-sm cfe-pri" disabled={saving || !dirty || !!head.problem} data-tip="Save to the file and go back to reading" data-key="Ctrl+S" onClick={() => void save({ thenClose: true })}>Save</button></>}
      header={<div className="reader edit-head" dir={rtl ? "rtl" : undefined} lang={rtl ? "ar" : undefined}>
        <textarea className="title title-in" aria-label="Title" dir="auto" rows={1} value={title} disabled={!!head.problem} placeholder="Title" spellCheck={false}
          ref={(el) => { if (el) { el.style.height = "auto"; el.style.height = el.scrollHeight + "px"; } }}
          onChange={(event) => writeHead({ title: event.target.value.replace(/[\r\n]+/g, " ") })}
          onKeyDown={(event) => { if (event.key === "Enter") { event.preventDefault(); editor.current?.focus(); } }} />
        <Properties values={values} folder={doc.folder} file={doc.relativePath} editing readOnly={!!head.problem} openKey="edit" actions={{
          onText: (key, value) => writeHead({ [key]: value }), onCategory: (categoryId) => writeHead({ categoryId }), onTags: (tags) => writeHead({ tags }),
        }} /></div>} />
    {runner.dialogs}
    <ClipSide vaultId={vault} doc={{ ...doc, attachments }} rtl={rtl} panels={offered.sidebarPanel} text={textNow}
      values={{ title, source: values.source, saved: values.saved, category: categoryName, tags: values.tags }}
      outline={lines.map((item) => ({ key: item.line + ":" + item.text, text: item.text, level: item.level - top + 1, go: () => editor.current?.goToLine(item.line) }))}
      onTop={() => editor.current?.goToLine(1)} onOpen={(to) => openClip(to, { newTab: true })} />
  </div>;
}

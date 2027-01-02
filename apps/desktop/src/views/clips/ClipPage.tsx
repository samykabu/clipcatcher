// One clip: as it reads, with its properties, links and pictures, in the side page or as a full tab.
// Editing is ClipEdit.tsx; this file is the reading side and the switch between the two.
import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { clips, errorText, links as linksApi, lock, plugins as pluginsApi, toCommandError } from "../../api/index";
import type { ClipDocument } from "../../api/index";
import { Crumb, PageActions, StatusItem, addPending, runCommand, useKeys, usePage, usePageTitle } from "../../shell/index";
import type { PageProps } from "../../shell/index";
import { Banner, Button, EmptyState, ErrorState, Icon, IconButton, LoadingRows, openMenu, toast } from "../../ui/index";
import type { MenuItem } from "../../ui/index";
import { copyMarkdown, failed, markClips, moveMenu, openClip, openLibrary, openOriginal, removeClips, setCategory, showInFolder } from "./actions";
import { ClipEdit, claimEdit, isEdited, releaseEdit } from "./ClipEdit";
import { Closed } from "./LibraryPage";
import { iconOf, runContribution, useContributions, useExports } from "./plugins";
import { Properties } from "./Properties";
import { Reading, outlineOf } from "./Reading";
import { ClipSide } from "./SidePanels";
import { touch, useAppSettings, useCategories, useLoad, useTree, useVault, useVersion } from "./vault";
import { count, folderLabel, isWebAddress, nowSeconds, pictureUrl, picturesGot, savedOn, siteOf, webPictureUrl } from "./words";

export interface ClipParams { id: string; edit?: boolean; /** "Continue editing": the name of the draft that was offered. The edit starts only if the vault still has that one. */ offered?: string }

/** Resolve a Markdown destination from its source. Only title links can use a title match. */
export async function resolveNote(vaultId: string, target: string, doc: ClipDocument | null): Promise<string | null> {
  let name = target, relativePath: string | undefined;
  if (/[\\/]|\.(?:md|md\.age)(?:#|$)/i.test(target)) {
    if (!doc) return null;
    let path: string;
    try { path = decodeURIComponent(target.split("#")[0]!).replace(/\\/g, "/").replace(/\.md\.age$/i, ".md"); }
    catch { return null; }
    if (/^(\/|[a-z]+:)/i.test(path)) return null;
    const parts = doc.relativePath.split("/").slice(0, -1);
    for (const part of path.split("/")) {
      if (part === "..") { if (!parts.pop()) return null; }
      else if (part && part !== ".") parts.push(part);
    }
    relativePath = parts.join("/");
    if (!/\.md$/i.test(relativePath)) relativePath += ".md";
    name = parts.at(-1)?.replace(/\.md$/i, "") ?? "";
  }
  name = name.trim();
  if (!name) return null;
  const from = doc?.relativePath;
  let hit = await linksApi.clipByTitle({ vaultId, title: name, relativePath, from });
  // Obsidian writes a path from the top of its vault, and a heading after the name. That top is the top of
  // the clips, or a folder above the note when the vault was imported into one: the nearest that fits.
  if (!hit && relativePath && !/^\.{1,2}[\\/]/.test(target)) {
    const top = decodeURIComponent(target.split("#")[0]!).replace(/\\/g, "/").replace(/(?:\.md(?:\.age)?)?$/i, ".md");
    const above = doc!.relativePath.split("/").slice(0, -2);
    for (; !hit && above.length; above.pop()) hit = await linksApi.clipByTitle({ vaultId, title: name, relativePath: [...above, top].join("/") });
  }
  if (!hit && !relativePath && name.includes("#")) {
    const note = name.split("#")[0]!.trim();
    if (note) hit = await linksApi.clipByTitle({ vaultId, title: note, from });
  }
  if (hit || relativePath) return hit?.id ?? null;
  const slug = (text: string) => text.toLowerCase().replace(/^\d{4}-\d{2}-\d{2}-/, "").replace(/[^\p{L}\p{N}]+/gu, "-").replace(/^-|-$/g, "");
  return doc?.links.from.find((ref) => slug(ref.title) === slug(name))?.id ?? null;
}

export function ClipPage({ params, place }: PageProps<ClipParams>) {
  const page = usePage();
  const { vaultId, readOnly: vaultReadOnly } = useVault();
  const version = useVersion("clips", "folders");
  // An unsaved edit that the vault keeps comes with the clip, every time it is read, until the person
  // saves it, drops it or keeps both. Nothing here uses it up.
  const doc = useLoad((id) => clips.clipGet({ vaultId: id, id: params.id, markRead: true }), [params.id, version]);
  const data = doc.data && doc.data.id === params.id ? doc.data : null;
  usePageTitle(data?.properties.title);
  // One editor per clip in this window: the same clip in the other pane stays on reading.
  const [owner] = useState(() => ({}));
  const editKey = (vaultId ?? "") + "\n" + params.id;
  const wantsEdit = !!params.edit && !!data && !vaultReadOnly && !data.readOnly && data.origin === "app";
  const mayEdit = wantsEdit && claimEdit(editKey, owner);
  // Held while this page edits; given back when it stops or goes.
  useEffect(() => { if (mayEdit) claimEdit(editKey, owner); return () => releaseEdit(editKey, owner); }, [mayEdit, editKey, owner]);
  useEffect(() => {
    if (!wantsEdit || mayEdit) return;
    toast("This clip is open for editing in another tab.");
    page.setParams({ edit: false });
  }, [wantsEdit, mayEdit]);
  // An edit starts from the clip as the vault has it at that moment, with its draft or without: what this
  // page read earlier may be older than a draft that was kept or dropped since.
  // The read must have worked: what this page has is never used in its place. A read that fails says so
  // and can be tried again. When the person chose "Continue editing", the draft that was offered must still
  // be the vault's; if it was dropped or replaced meanwhile, the page goes back to reading, refreshed.
  const [editDoc, setEditDoc] = useState<ClipDocument | null>(null);
  const [editProblem, setEditProblem] = useState<string | null>(null);
  const [editTry, setEditTry] = useState(0);
  useEffect(() => {
    setEditDoc(null);
    setEditProblem(null);
    if (!mayEdit || !vaultId) return;
    let live = true;
    clips.clipGet({ vaultId, id: params.id }).then((fresh) => {
      if (!live) return;
      if (params.offered && fresh.draft?.id !== params.offered) {
        toast("That unsaved edit is no longer there. The clip is shown as it is in the file.");
        page.setParams({ edit: false, offered: undefined });
        doc.reload();
      } else setEditDoc(fresh);
    }, (reason: unknown) => {
      if (!live) return;
      const error = toCommandError(reason);
      // A vault that closed takes the page with it; anything else is said here.
      if (error.code !== "vault_locked" && error.code !== "vault_changed") setEditProblem(errorText(error));
    });
    return () => { live = false; };
  }, [mayEdit, vaultId, params.id, params.offered, editTry]);
  // Opening a clip marks it read; lists that show it follow.
  const told = useRef("");
  useEffect(() => { if (data && told.current !== data.id) { told.current = data.id; touch("home"); } }, [data]);

  if (!vaultId) return <div className="content lib"><Closed what="this clip" /></div>;
  const crumb = place === "tab" && <Crumb><Icon name="clip" size={14} /><button type="button" onClick={() => openLibrary()}>Clips</button>
    {data && <><Icon name="chevR" size={12} /><button type="button" dir="auto" onClick={() => openLibrary({ folder: data.folder })}>{folderLabel(data.folder)}</button>
      <Icon name="chevR" size={12} /><b dir="auto">{data.properties.title}</b></>}</Crumb>;
  if (doc.error && !data) return <div className="content lib">{crumb}{doc.error.code === "not_found"
    ? <EmptyState icon="file" title="This clip is not here any more" actions={<Button onClick={() => place === "peek" ? page.closePeek() : openLibrary()}>{place === "peek" ? "Close" : "Open your clips"}</Button>}>
      It was deleted, or its file was moved outside the app. Deleted clips are kept for 30 days.</EmptyState>
    : <ErrorState title="This clip could not be read" message={doc.error.message} detail={doc.error.code} onRetry={doc.reload} />}</div>;
  if (!data) return <div className="content lib">{crumb}<div className="doc"><div className="reader"><div className="skel" style={{ height: 34, width: "70%", marginBottom: 18 }} /><LoadingRows count={9} label="Reading the clip" /></div></div></div>;
  const canEdit = !vaultReadOnly && !data.readOnly && data.origin === "app";
  if (mayEdit && editDoc?.id === data.id) return <ClipEdit key={data.id} doc={editDoc} place={place} crumb={crumb} onClose={() => { page.setParams({ edit: false, offered: undefined }); doc.reload(); }} />;
  const notice = mayEdit && editProblem ? <Banner kind="bad" title="This clip could not be read for editing" actions={<><Button size="sm" kind="primary" onClick={() => setEditTry((n) => n + 1)}>Try again</Button>
    <Button size="sm" onClick={() => page.setParams({ edit: false, offered: undefined })}>Keep reading</Button></>}>{editProblem} Nothing was changed.</Banner> : null;
  // The draft of an edit that is open in another tab of this window is that editor's, not an offer.
  const shown = data.draft && isEdited(editKey) ? { ...data, draft: null } : data;
  return <ClipRead doc={shown} place={place} crumb={crumb} canEdit={canEdit} reload={doc.reload} notice={notice} />;
}

function ClipRead({ doc, place, crumb, canEdit, reload, notice }: { doc: ClipDocument; place: "tab" | "peek"; crumb: React.ReactNode; canEdit: boolean; reload: () => void; notice?: React.ReactNode }) {
  const page = usePage();
  const { vaultId } = useVault();
  const [settings] = useAppSettings();
  const cats = useCategories();
  const tree = useTree().data;
  const contributions = useContributions();
  const offered = doc.sealed ? { clipToolbar: [], sidebarPanel: [] } : contributions;
  const exports = useExports();
  const id = doc.id, p = doc.properties;
  const vault = vaultId!;
  const scroller = useRef<HTMLDivElement>(null);

  /* ---------- reading progress ---------- */
  const progress = useRef(doc.progress);
  const [readSoFar, setReadSoFar] = useState(doc.progress);
  useEffect(() => {
    setReadSoFar(doc.progress);
    const el = scroller.current;
    if (!el) return;
    progress.current = doc.progress;
    // Come back to where the reading stopped. A finished clip opens at the top.
    const room = el.scrollHeight - el.clientHeight;
    el.scrollTop = doc.progress > 3 && doc.progress < 97 && room > 0 ? room * doc.progress / 100 : 0;
    let timer: ReturnType<typeof setTimeout> | undefined;
    const send = () => { timer = undefined; return clips.clipProgressSet({ vaultId: vault, id, progress: progress.current }).then(() => touch("home"), () => {}); };
    // A lock, switch or Quit within that moment: the place is written with the last flush. It answers
    // "nothing unwritten" in any case, because a reading position must never hold a vault open.
    const off = addPending({ flush: async () => { if (timer) { clearTimeout(timer); await send(); } return true; } });
    const onScroll = () => {
      const space = el.scrollHeight - el.clientHeight;
      const now = space <= 0 ? 100 : Math.round(Math.min(1, el.scrollTop / space) * 100);
      if (Math.abs(now - progress.current) < 3) return;
      progress.current = now;
      setReadSoFar(now);
      clearTimeout(timer);
      timer = setTimeout(send, 900);
    };
    el.addEventListener("scroll", onScroll, { passive: true });
    return () => { off(); el.removeEventListener("scroll", onScroll); if (timer) { clearTimeout(timer); void send(); } };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [id, vault]);

  /* ---------- links and pictures ---------- */
  const pictures = useMemo(() => new Map(doc.attachments.map((item) => [item.target, item.url])), [doc.attachments]);
  const readingLinks = useMemo(() => ({
    // A picture the vault does not hold is shown from its web address, through the app. This covers the
    // ones the text names in a way the hub's list does not, such as a link around a picture file.
    picture: (target: string) => pictureUrl(pictures, target) ?? (isWebAddress(target) ? webPictureUrl(target) : null),
    url: (address: string) => openOriginal(address),
    note: (target: string, how: { newTab: boolean }) => { resolveNote(vault, target, doc).then((found) => {
      if (!found) toast("No clip with that name yet.");
      else if (place === "peek" && !how.newTab) page.go({ id: found });
      else openClip(found, how);
    }, failed); },
  }), [pictures, vault, doc, place, page]);
  const outline = useMemo(() => outlineOf(doc.markdown, doc.properties.title), [doc.markdown, doc.properties.title]);
  const anchor = place + "-";
  const jump = (target: string) => scroller.current?.querySelector<HTMLElement>("#" + CSS.escape(anchor + target))?.scrollIntoView({ block: "start", behavior: "smooth" });

  /* ---------- actions ---------- */
  // Going into the edit is the page's business (ClipPage): it reads the clip again first. "Continue editing"
  // says which draft was offered, so a draft that was dropped or replaced since is never continued.
  const draftOffered = doc.draft?.id ?? null;
  const edit = useCallback(() => {
    if (canEdit) page.setParams({ edit: true, offered: draftOffered ?? undefined });
  }, [canEdit, page, draftOffered]);
  const toggleRead = () => void markClips(vault, [id], !doc.read, true).then(() => toast(doc.read ? "Marked as unread." : "Marked as read."));
  const setTags = (tags: string[]) => { clips.clipSave({ vaultId: vault, id, expectedRevision: doc.revision, properties: { tags } }).then(() => { touch("clips", "tags"); reload(); }, (error: unknown) => { failed(error); reload(); }); };
  const remove = () => void removeClips(vault, [id], p.title).then((gone) => { if (gone && place === "peek") page.closePeek(); });
  // "Get pictures": the web pictures of this clip are copied into the vault, as a new clip gets them. It is
  // an edit of the clip, so it waits for an unsaved edit to be saved or dropped and names the revision shown.
  const onWeb = doc.attachments.filter((item) => item.remote).length;
  const getting = useRef(false);
  const getPictures = () => {
    if (getting.current) return;
    if (doc.draft || isEdited(vault + "\n" + id)) { toast("Save or discard your unsaved edit of this clip first."); return; }
    getting.current = true;
    toast(`Getting ${count(onWeb, "picture")} of this clip.`);
    clips.clipPicturesGet({ vaultId: vault, id, expectedRevision: doc.revision }).then((got) => {
      if (got.kept) touch("clips", "home");
      toast(picturesGot(got), { bad: !got.kept && got.failed > 0 });
    }, (reason: unknown) => {
      const error = toCommandError(reason);
      if (error.code === "conflict") toast("This clip changed meanwhile, so its pictures were left as they are. Try again.", { bad: true });
      else failed(reason);
    }).finally(() => { getting.current = false; reload(); });
  };
  const more = (button: HTMLElement) => openMenu(button, [
    { label: doc.read ? "Mark as unread" : "Mark as read", icon: "check", keys: "M", run: toggleRead },
    canEdit && { label: "Move to…", icon: "arrow", run: () => moveMenu(button, vault, tree, [id], doc.folder) },
    canEdit && onWeb > 0 && settings.pictures && { label: "Get pictures", icon: "image", run: getPictures },
    { label: "Copy as Markdown", icon: "copy", run: () => void copyMarkdown(vault, id) },
    ...exports(vault, [id]),
    { label: "Show in folder", icon: "folder", run: () => showInFolder(vault, id) },
    !!p.source && { label: "Open original", icon: "ext", keys: "O", run: () => openOriginal(p.source) },
    { label: "Print", icon: "file", run: () => window.print() },
    canEdit && "-", canEdit && { label: "Delete", icon: "trash", danger: true, run: remove },
  ], { right: true, label: "More" });
  useKeys({ E: () => { if (!canEdit) return false; edit(); }, M: toggleRead, O: () => { if (!p.source) return false; openOriginal(p.source); } });

  const pinned = offered.clipToolbar.filter((item) => item.pinned), rest = offered.clipToolbar.filter((item) => !item.pinned);
  const input = { kind: "clip" as const, id };
  const draft = doc.draft;
  const why = doc.origin === "other" ? "This file was not made by ClipCatcher. It is shown as it is and never changed here."
    : doc.origin === "unknown" ? "This clip is encrypted, but the app cannot tell that it came from this vault. It is shown and kept apart: not merged, not given to plugins or agents."
      : doc.readOnly ? "This clip can only be read." : null;

  return <div className="content lib">{crumb}
    <PageActions>
      {pinned.map((item) => <IconButton key={item.pluginId + item.command} icon={iconOf(item.icon)} label={`${item.title} (${item.pluginName})`} onClick={() => void runContribution(vault, item, input)} />)}
      {offered.clipToolbar.length > 0 && <IconButton icon="puzzle" label="Plugins" aria-haspopup="menu" onClick={(event) => openMenu(event.currentTarget, [
        ...(rest.length ? [{ head: "Added by plugins" }, ...rest.map((item): MenuItem => ({ label: `${item.title} · ${item.pluginName}${item.ready ? "" : " (asks first)"}`, icon: iconOf(item.icon), run: () => void runContribution(vault, item, input) })), "-" as const] : []),
        { head: "Pin to the toolbar" }, ...offered.clipToolbar.map((item): MenuItem => ({ label: item.title, checked: item.pinned,
          run: () => { pluginsApi.contributionPin({ place: item.place, pluginId: item.pluginId, command: item.command, pinned: !item.pinned }).catch(failed); } })),
        "-", { label: "Manage plugins", icon: "plug", run: () => { runCommand("settings.plugins"); } }], { label: "Plugins", right: true })} />}
      {canEdit && <Button size="sm" icon="edit" data-tip="Edit this clip" data-key="E" onClick={edit}>Edit</Button>}
      <IconButton icon="copy" label="Copy as Markdown" onClick={() => void copyMarkdown(vault, id)} />
      <IconButton icon="more" label="More: move, save as, print, open original" aria-haspopup="menu" onClick={(event) => more(event.currentTarget)} />
    </PageActions>
    {notice}
    {why && <Banner icon="info" title={doc.origin === "unknown" ? "Unknown origin" : "Read only"}>{why}</Banner>}
    {draft && canEdit && <Banner icon="edit" title="An unsaved edit was kept" actions={<><Button size="sm" kind="primary" onClick={edit}>Continue editing</Button>
      <Button size="sm" onClick={() => { lock.draftDrop({ vaultId: vault, id, draft: draft.id }).then(() => { reload(); touch("clips"); }, failed); }}>Discard it</Button></>}>
      You were editing this clip when the vault closed, {savedOn(draft.savedAt, nowSeconds())}. Your edit was kept{doc.encrypted ? ", encrypted," : ""} and is not in the file yet.</Banner>}
    <div className="doc" ref={scroller} tabIndex={-1}>
      <article className="reader" dir={doc.properties.dir ?? (doc.rtl ? "rtl" : undefined)} lang={doc.properties.lang ?? (doc.rtl ? "ar" : undefined)}>
        <h1 className="title" dir="auto">{p.title}</h1>
        <div className="kicker" dir="ltr" style={doc.rtl ? { justifyContent: "flex-end" } : undefined}>
          {(p.site || p.feedSource || p.source) && <span dir="auto">{p.site || p.feedSource || siteOf(p.source)}</span>}{p.author && <><span>·</span><span dir="auto">{p.author}</span></>}
          {(p.site || p.feedSource || p.source || p.author) && <span>·</span>}<span>{doc.origin === "app" && !p.source ? "written" : "saved"} {p.saved ? savedOn(Date.parse(p.saved) / 1000 || null, nowSeconds()) : "some time ago"}</span>
          <span>·</span><span>{doc.minutes} min read</span>{(doc.sealed || doc.encrypted) && <span className="state-ic" role="img" aria-label={doc.sealed ? "Protected folder" : "Encrypted on disk"} data-tip={doc.sealed ? "Protected folder" : "Encrypted on disk"}><Icon name="lock" size={13} /></span>}</div>
        <Properties values={p} folder={doc.folder} file={doc.relativePath} suggested={doc.suggestedCategoryId} readOnly={!canEdit} actions={{
          onFolder: (button) => moveMenu(button, vault, tree, [id], doc.folder),
          onSource: () => openOriginal(p.source), onFile: () => showInFolder(vault, id),
          onCategory: (categoryId) => void setCategory(vault, [id], categoryId, cats.name(categoryId), p.categoryId),
          onTags: setTags,
          onTag: (tag, button) => openMenu(button, [{ label: `Show all clips tagged #${tag}`, icon: "tag", run: () => openLibrary({ tag }) },
            canEdit && { label: "Remove tag", icon: "x", run: () => setTags(p.tags.filter((other) => other !== tag)) }], { label: "#" + tag }),
        }} foot={doc.suggestedCategoryId && canEdit && <div className="suggest"><Icon name="wand" /><span>Suggested category: <span className={"chip cat cat-" + cats.tone(doc.suggestedCategoryId)} dir="auto">{cats.name(doc.suggestedCategoryId)}</span></span>
          <span className="why">From the words in this clip. It is only a suggestion until you accept it.</span>
          <Button size="sm" kind="primary" onClick={() => void setCategory(vault, [id], doc.suggestedCategoryId, cats.name(doc.suggestedCategoryId), p.categoryId)}>Accept</Button>
          <Button size="sm" onClick={() => { clips.clipSuggestionDismiss({ vaultId: vault, id }).then(() => { touch("clips", "home"); toast("Suggestion dismissed."); }, failed); }}>Dismiss</Button></div>} />
        <Reading markdown={doc.markdown} title={p.title} links={readingLinks} pictures={settings.pictures} anchor={anchor} />
        <DocLinks doc={doc} onOpen={(to, newTab) => place === "peek" && !newTab ? page.go({ id: to }) : openClip(to, { newTab })} />
        {place === "peek" && <div className="endbar" dir="ltr"><span className="muted">Next and previous clip of the list: <kbd>J</kbd> and <kbd>K</kbd>.</span></div>}
      </article>
    </div>
    <ClipSide vaultId={vault} doc={doc} rtl={doc.rtl} panels={offered.sidebarPanel} text={doc.markdown}
      values={{ title: p.title, source: p.source, saved: p.saved, category: p.categoryId ? cats.name(p.categoryId) : "", tags: p.tags }}
      outline={outline.map((heading) => ({ key: heading.id, text: heading.text, level: heading.level, go: () => jump(heading.id) }))}
      onTop={() => scroller.current?.scrollTo({ top: 0, behavior: "smooth" })} onOpen={(to, newTab) => openClip(to, { newTab })} />
    <StatusItem>{doc.minutes} min read, {count(doc.words, "word")}, {readSoFar >= 97 ? "read to the end" : readSoFar > 3 ? `${readSoFar}% read` : doc.read ? "read" : "unread"}</StatusItem>
  </div>;
}

function DocLinks({ doc, onOpen }: { doc: ClipDocument; onOpen: (id: string, newTab: boolean) => void }) {
  const row = (ref: { id: string; title: string; folder: string }) => <button key={ref.id} type="button" className="linkrow" onClick={(event) => onOpen(ref.id, event.ctrlKey || event.metaKey)}>
    <span className="trunc" dir="auto">{ref.title}</span><small dir="auto">{folderLabel(ref.folder)}</small></button>;
  const to = <div><h3><Icon name="link" size={14} />Links to this clip <span className="muted">{doc.links.to.length}</span></h3>
    {doc.links.to.length ? doc.links.to.map(row) : <p className="muted">No other clip links here yet.</p>}</div>;
  const from = <div><h3><Icon name="arrow" size={14} />Links from this clip <span className="muted">{doc.links.from.length}</span></h3>
    {doc.links.from.length ? doc.links.from.map(row) : <p className="muted">Type [[ while editing to link another clip.</p>}
    {doc.links.unresolved.length > 0 && <p className="muted" dir="auto">No clip yet for: {doc.links.unresolved.map((name) => `[[${name}]]`).join(", ")}</p>}</div>;
  return <section className="doclinks" dir="ltr" aria-label="Links">{to}{from}</section>;
}

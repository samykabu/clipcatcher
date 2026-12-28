// Markdown files in the vault that the app did not make. They are listed and can be read; never changed.
import { clips } from "../../api/index";
import { usePage } from "../../shell/index";
import type { PageProps } from "../../shell/index";
import { Crumb, usePageTitle } from "../../shell/index";
import { Banner, EmptyState, ErrorState, Icon, LoadingRows } from "../../ui/index";
import { PAGES, openLibrary } from "./actions";
import { Closed } from "./LibraryPage";
import { Reading } from "./Reading";
import { useLoad, useVault, useVersion } from "./vault";

export function OtherNotes() {
  const page = usePage();
  const notes = useLoad((vaultId) => clips.otherNotes({ vaultId }), [useVersion("clips", "folders")]);
  if (notes.error && !notes.data) return <ErrorState message={notes.error.message} detail={notes.error.code} onRetry={notes.reload} />;
  if (!notes.data) return <div className="scroll"><LoadingRows count={6} label="Reading the notes" /></div>;
  if (!notes.data.length) return <EmptyState icon="file" title="No other notes">Markdown files that something else put in this vault are listed here. The app reads them and never changes them.</EmptyState>;
  return <div className="scroll"><div className="others" role="list" aria-label="Other notes">
    <p className="muted">Markdown files in this vault that ClipCatcher did not make. They can be read here and are never changed.</p>
    {notes.data.map((note, index) => <button key={note.id} type="button" role="listitem" className="lrow" data-idx={index}
      onClick={(event) => event.ctrlKey ? page.go({ id: note.id }, PAGES.note) : page.openPeek(PAGES.note, { id: note.id })}>
      <Icon name="file" /><span className="tt"><b dir="auto">{note.title}</b><small className="mono" dir="auto">{note.path}</small></span></button>)}</div></div>;
}

export function NotePage({ params, place }: PageProps<{ id: string }>) {
  const { vaultId } = useVault();
  const note = useLoad((id) => clips.otherNoteGet({ vaultId: id, id: params.id }), [params.id, useVersion("clips")]);
  usePageTitle(note.data?.note.title);
  const crumb = place === "tab" && <Crumb><Icon name="clip" size={14} /><button type="button" onClick={() => openLibrary()}>Clips</button><Icon name="chevR" size={12} />
    <button type="button" onClick={() => { openLibrary(); }}>Other notes</button>{note.data && <><Icon name="chevR" size={12} /><b dir="auto">{note.data.note.title}</b></>}</Crumb>;
  if (!vaultId) return <div className="content lib">{crumb}<Closed what="this note" /></div>;
  if (note.error && !note.data) return <div className="content lib">{crumb}{note.error.code === "not_found"
    ? <EmptyState icon="file" title="This note is not here any more">Its file was moved or deleted outside the app.</EmptyState>
    : <ErrorState message={note.error.message} detail={note.error.code} onRetry={note.reload} />}</div>;
  if (!note.data) return <div className="content lib">{crumb}<div className="scroll"><LoadingRows count={8} label="Reading the note" /></div></div>;
  return <div className="content lib">{crumb}
    <Banner icon="info" title="Not made by ClipCatcher">This file is shown as it is and is never changed here. <span className="mono" dir="auto">{note.data.note.path}</span></Banner>
    <div className="doc"><article className="reader"><h1 className="title" dir="auto">{note.data.note.title}</h1>
      <Reading markdown={note.data.markdown.replace(/^\s*# .*\r?\n/, "")} /></article></div></div>;
}

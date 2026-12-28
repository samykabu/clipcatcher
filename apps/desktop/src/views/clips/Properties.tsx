// The properties on top of a clip: folder, source, author, dates, category, tags, file. Read with a few
// direct actions (move, category, tags), or as fields while the clip is edited.
import { useState } from "react";
import type { ReactNode } from "react";
import { useOpen } from "../../shell/index";
import { Icon, Tag, cx, openMenu } from "../../ui/index";
import type { IconName, MenuItem } from "../../ui/index";
import { useAppSettings, useCategories, useTags } from "./vault";
import { cleanTag, dateWritten, folderLabel, siteOf } from "./words";

export interface PropValues { source: string | null; author: string | null; published: string | null; saved: string | null; categoryId: string | null; tags: string[] }
export interface PropActions {
  /** Read: open the move menu at the button. */ onFolder?: (button: HTMLElement) => void;
  onSource?: () => void; onFile?: () => void; onTag?: (tag: string, button: HTMLElement) => void;
  /** Set or clear the category. */ onCategory?: (categoryId: string | null) => void;
  onTags?: (tags: string[]) => void;
  /** Editing: a text property changed. */ onText?: (key: "source" | "author" | "published", value: string | null) => void;
}

function Prop({ name, icon, wide, children }: { name: string; icon: IconName; wide?: boolean; children: ReactNode }) {
  return <div className={cx("prop", wide && "wide")}><span className="k"><Icon name={icon} size={14} />{name}</span><span className="v">{children}</span></div>;
}

/** Whether properties start open: the app's setting decides; "as I left it" remembers per vault. */
export function usePropsOpen(key: string): [boolean, (open: boolean) => void] {
  const [settings] = useAppSettings();
  const [left, setLeft] = useOpen("props:" + key, true);
  const [here, setHere] = useState<boolean | null>(null);
  if (settings.propertiesDefault === "left") return [left, setLeft];
  return [here ?? settings.propertiesDefault === "open", setHere];
}

/** A path that reads left to right whatever script its parts are in: each part keeps its own direction. */
const pathParts = (path: string) => path.split("/").map((part, i) => <span key={i}>{i > 0 && "/"}<bdi>{part}</bdi></span>);

export function Properties({ values, folder, file, suggested, editing, readOnly, actions, openKey = "clip", foot }: {
  values: PropValues; folder: string; file: string; suggested?: string | null; editing?: boolean; readOnly?: boolean; actions: PropActions; openKey?: string;
  /** Under the grid: the suggestion strip. */ foot?: ReactNode;
}) {
  const [open, setOpen] = usePropsOpen(openKey);
  const cats = useCategories();
  const known = useTags();
  const [adding, setAdding] = useState(false);
  const can = !readOnly;
  const categoryMenu = (button: HTMLElement) => openMenu(button, [{ head: "Category" },
    ...cats.list.map((cat): MenuItem => ({ label: cat.name + (suggested === cat.id ? "  (suggested)" : ""), swatch: cats.tone(cat.id), checked: values.categoryId === cat.id, run: () => actions.onCategory?.(cat.id) })),
    "-", { label: "No category", checked: values.categoryId === null, run: () => actions.onCategory?.(null) }], { label: "Category" });
  const addTag = (typed: string) => { const tag = cleanTag(typed); setAdding(false); if (tag && !values.tags.includes(tag)) actions.onTags?.([...values.tags, tag]); };
  const text = (key: "source" | "author" | "published", label: string, placeholder: string) => <input className="input pin" aria-label={label} dir="auto" placeholder={placeholder}
    value={values[key] ?? ""} onChange={(event) => actions.onText?.(key, event.target.value === "" ? null : event.target.value)} />;

  return <section className="props" aria-label="Properties">
    <button type="button" className="props-h" aria-expanded={open} onClick={() => setOpen(!open)}><Icon name={open ? "chevD" : "chevR"} size={12} /><span>Properties</span>
      {!open && <span className="sum"><span dir="auto">{folderLabel(folder)}</span>{values.categoryId && <span className={"chip cat cat-" + cats.tone(values.categoryId)} dir="auto">{cats.name(values.categoryId)}</span>}
        <span dir="auto">{values.tags.map((tag) => "#" + tag).join(" ")}</span></span>}</button>
    {open && <div className="props-g">
      <Prop name="Folder" icon="folder">{actions.onFolder && can && !editing
        ? <button type="button" className="pv" dir="auto" aria-haspopup="menu" aria-label={`Folder: ${folderLabel(folder)}. Move to another folder`} onClick={(event) => actions.onFolder!(event.currentTarget)}>{folderLabel(folder)}</button>
        : <span dir="auto" data-tip={editing ? "Save or cancel the edit to move the clip" : undefined}>{folderLabel(folder)}</span>}</Prop>
      <Prop name="Source" icon="link">{editing ? text("source", "Source", "https://") : values.source
        ? <button type="button" className="pv mono" dir="auto" aria-label={`Source: ${siteOf(values.source)}. Open the original page`} onClick={actions.onSource}>{siteOf(values.source)}</button>
        : <span className="muted">Written here</span>}</Prop>
      <Prop name="Author" icon="edit">{editing ? text("author", "Author", "Unknown") : values.author ? <span dir="auto">{values.author}</span> : <span className="muted">Unknown</span>}</Prop>
      <Prop name="Published" icon="today">{editing ? text("published", "Published", "2026-12-24") : values.published ? dateWritten(values.published) : <span className="muted">Unknown</span>}</Prop>
      <Prop name="Saved" icon="later">{values.saved ? dateWritten(values.saved) : <span className="muted">Unknown</span>}</Prop>
      <Prop name="Category" icon="tag">{!can ? (values.categoryId ? <span className={"chip cat cat-" + cats.tone(values.categoryId)} dir="auto">{cats.name(values.categoryId)}</span> : <span className="muted">None</span>)
        : values.categoryId ? <button type="button" className={"chip cat cat-" + cats.tone(values.categoryId)} dir="auto" aria-haspopup="menu" aria-label={`Category: ${cats.name(values.categoryId)}. Change`}
          onClick={(event) => categoryMenu(event.currentTarget)}>{cats.name(values.categoryId)}</button>
          : <button type="button" className="chip dash" aria-haspopup="menu" aria-label="Choose a category" onClick={(event) => categoryMenu(event.currentTarget)}>Choose</button>}</Prop>
      <Prop name="Tags" icon="tag" wide>
        {values.tags.map((tag) => editing && can
          ? <span key={tag} className="tag rm" dir="auto">#{tag}<button type="button" aria-label={`Remove the tag ${tag}`} onClick={() => actions.onTags?.(values.tags.filter((other) => other !== tag))}><Icon name="x" size={10} /></button></span>
          : actions.onTag ? <button key={tag} type="button" className="tag" dir="auto" aria-haspopup="menu" onClick={(event) => actions.onTag!(tag, event.currentTarget)}>#{tag}</button> : <Tag key={tag} name={tag} />)}
        {can && actions.onTags && (adding
          ? <><input className="input pin tagin" aria-label="New tag" list="cf-known-tags" dir="auto" autoFocus placeholder="New tag" maxLength={60}
            onBlur={(event) => addTag(event.target.value)} onKeyDown={(event) => { event.stopPropagation(); if (event.key === "Enter") { event.preventDefault(); addTag(event.currentTarget.value); } else if (event.key === "Escape") setAdding(false); }} />
            <datalist id="cf-known-tags">{known.filter((item) => !values.tags.includes(item.tag)).map((item) => <option key={item.tag} value={item.tag} />)}</datalist></>
          : <button type="button" className="chip dash" aria-label="Add a tag" onClick={() => setAdding(true)}><Icon name="plus" size={11} />tag</button>)}
        {!values.tags.length && !(can && actions.onTags) && <span className="muted">None</span>}
      </Prop>
      <Prop name="File" icon="file" wide>{actions.onFile ? <button type="button" className="pv mono" dir="ltr" aria-label={`File: ${file}. Show it in its folder`} onClick={actions.onFile}>{pathParts(file)}</button>
        : <span className="mono" dir="ltr">{pathParts(file)}</span>}</Prop>
    </div>}
    {open && foot}
  </section>;
}

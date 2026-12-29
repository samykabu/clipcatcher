import { UnreadTab } from "../../ui/UnreadTab";
import { ProtectedMark } from "./Card";
// The three other shapes of the clip list: a board of columns, a table and a timeline by day.
import { memo, useEffect, useLayoutEffect, useRef, useState } from "react";
import { clips } from "../../api/index";
import type { ClipCard, ClipGroup, ClipGroupBy, ClipQuery, ClipSort } from "../../api/index";
import { Checkbox, ErrorState, Icon, LoadingRows, Tag, currentDrag, cx, toast } from "../../ui/index";
import { markClips, moveClips, setCategory } from "./actions";
import { ClipCardView, Suggestion, Thumb, itemProps, stateClass } from "./Card";
import type { ClipTools, ItemState, RowProps } from "./Card";
import { useClipList } from "./list";
import { useLoad, useVersion, useTree } from "./vault";
import { COLUMNS } from "./view";
import type { Look } from "./view";
import { DATE_GROUPS, count, dateOf, daysAgo, folderLabel, savedOn } from "./words";

/** What a list needs to know about ticks and the side page, the same for every row. */
export interface Marks { peekId: string | null; sel: ReadonlySet<string>; picking: boolean }
const bidi = (card: ClipCard) => card.rtl ? { dir: "rtl" as const, lang: "ar" } : {};

/* ---------- parts ---------- */
// A list may hold thousands of rows. It is drawn in parts of a few dozen rows each. A part far from the
// window is an empty box of the height it had (or is guessed to have), so loading, scrolling and changing
// the layout cost what is near the screen, not the whole list; and a part is only worked out again when
// one of its own rows changed.
interface PartProps {
  kind: "card" | "row" | "day"; items: ClipCard[]; from: number; to: number; tools: ClipTools; marks: Marks;
  pictures: boolean; onPick: (card: ClipCard) => void; now: number; hide?: string;
  /** Drawn from the start, before the browser has said whether it is near the window. Read once. */ first?: boolean;
  /** The list is short: every part is drawn. */ whole?: boolean;
}
function samePart(a: PartProps, b: PartProps): boolean {
  if (a.kind !== b.kind || a.from !== b.from || a.to !== b.to || a.tools !== b.tools || a.pictures !== b.pictures || a.onPick !== b.onPick || a.now !== b.now
    || a.hide !== b.hide || a.marks.picking !== b.marks.picking || a.whole !== b.whole) return false;
  for (let i = a.from; i < a.to; i++) {
    const before = a.items[i], after = b.items[i];
    if (before !== after) return false;
    if (before && a.marks !== b.marks && (a.marks.sel.has(before.id) !== b.marks.sel.has(before.id) || (a.marks.peekId === before.id) !== (b.marks.peekId === before.id))) return false;
  }
  return true;
}
/** A list up to this long is drawn whole; a longer one only near the window. */
const WHOLE = 240;
/** How far above and below the window parts are drawn. */
const NEAR = "700px 0px 700px 0px";
/** Height of one item in a part, as last measured; the guess for parts that were never drawn. */
const perItem: Record<PartProps["kind"], number> = { card: 88, row: 37, day: 78 };
const PART_CLASS = { card: "cards", row: "tblpart", day: "tl-part" } as const;
const Part = memo(function Part({ kind, items, from, to, tools, marks, pictures, onPick, now, hide = "", first = false, whole = false }: PartProps) {
  const box = useRef<HTMLDivElement>(null);
  const height = useRef(0);
  const [drawn, setDrawn] = useState(first || whole);
  // Rows that hold the keyboard or the open side page stay, wherever the window is.
  const held = marks.peekId !== null && items.slice(from, to).some((card) => card.id === marks.peekId);
  useEffect(() => {
    const el = box.current, root = el?.closest<HTMLElement>("[data-list]");
    if (!el || !root || whole) return;
    const watch = new IntersectionObserver((entries) => { const last = entries[entries.length - 1]!;
      setDrawn(last.isIntersecting || el.contains(document.activeElement)); }, { root, rootMargin: NEAR });
    watch.observe(el);
    return () => watch.disconnect();
  }, [whole]);
  const show = drawn || held || whole;
  useLayoutEffect(() => {
    const el = box.current;
    if (!el || !show) return;
    const size = new ResizeObserver(() => { const tall = el.offsetHeight; if (tall > 0) { height.current = tall; perItem[kind] = tall / Math.max(1, to - from); } });
    size.observe(el);
    return () => size.disconnect();
  }, [show, kind, from, to]);
  if (!show) return <div ref={box} className={PART_CLASS[kind] + " far"} role="presentation" data-from={from} data-to={to}
    style={{ height: height.current || Math.round(perItem[kind] * (to - from)) }} />;
  const rows = [];
  for (let index = from; index < to; index++) {
    const card = items[index]!;
    const row = { card, tools, index, open: card.id === marks.peekId, picked: marks.sel.has(card.id), selecting: marks.picking, pictures, onPick, now };
    rows.push(kind === "card" ? <ClipCardView key={card.id} {...row} /> : kind === "row" ? <TableRow key={card.id} {...row} hide={hide} /> : <TimelineRow key={card.id} {...row} />);
  }
  if (kind === "row") return <div ref={box} className="tblpart" role="rowgroup" data-from={from} data-to={to}><table className="tbl" role="presentation"><Columns hide={hide} picking={marks.picking} /><tbody role="presentation">{rows}</tbody></table></div>;
  return <div ref={box} className={PART_CLASS[kind]} data-from={from} data-to={to}>{rows}</div>;
}, samePart);
/**
 * Which parts are drawn before the browser has looked: the ones at the top, the ones around the row the
 * reader was at (`at`), and the ones that were added below while the list was on screen.
 */
function useFirst(count: number, at: number | null | undefined) {
  const had = useRef(Number.POSITIVE_INFINITY);
  useEffect(() => { had.current = count; }, [count]);
  return (from: number, to: number, size: number) => from >= had.current || (at === null || at === undefined || at < 0 ? from < Math.max(size, 60) : to > at - size && from < at + 2 * size);
}
const partsOf = (count: number, size: number, start = 0): [number, number][] =>
  Array.from({ length: Math.ceil(count / size) }, (_, part): [number, number] => [start + part * size, start + Math.min(count, (part + 1) * size)]);

/* ---------- cards ---------- */
const CARD_MIN = 258, GAP = 16, SIDE = 20, ROWS = 3;
export const CardGrid = memo(function CardGrid({ items, tools, marks, pictures, onPick, now, at }: {
  items: ClipCard[]; tools: ClipTools; marks: Marks; pictures: boolean; onPick: (card: ClipCard) => void; now: number; /** Index of the row to start at. */ at?: number | null;
}) {
  const first = useFirst(items.length, at);
  const host = useRef<HTMLDivElement>(null);
  const [columns, setColumns] = useState(4);
  useLayoutEffect(() => {
    const el = host.current;
    if (!el) return;
    // The same sum the grid does for `repeat(auto-fill, minmax(258px, 1fr))`, so a part always ends on a full row.
    const measure = () => setColumns(Math.max(1, Math.floor((el.clientWidth - 2 * SIDE + GAP) / (CARD_MIN + GAP))));
    measure();
    const watch = new ResizeObserver(measure);
    watch.observe(el);
    return () => watch.disconnect();
  }, []);
  return <div ref={host} className={cx("cardparts", marks.picking && "selecting")}>{partsOf(items.length, columns * ROWS).map(([from, to]) =>
    <Part key={from} kind="card" items={items} from={from} to={to} tools={tools} marks={marks} pictures={pictures} onPick={onPick} now={now} first={first(from, to, columns * ROWS)} whole={items.length <= WHOLE} />)}</div>;
});

/* ---------- board ---------- */
const FIRST = 5;
export function Board({ query, by, tools, pictures, now, peekId, sel, picking, onPick }: {
  query: ClipQuery; by: ClipGroupBy; tools: ClipTools; pictures: boolean; now: number; peekId: string | null; sel: ReadonlySet<string>; picking: boolean; onPick: (card: ClipCard) => void;
}) {
  const key = JSON.stringify(query);
  const groups = useLoad((vaultId) => clips.clipsGroups({ vaultId, query, by }), [key, by, useVersion("clips", "folders", "categories")]);
  if (groups.error && !groups.data) return <ErrorState message={groups.error.message} detail={groups.error.code} onRetry={groups.reload} />;
  if (!groups.data) return <LoadingRows count={8} label="Reading the columns" />;
  const shown = by === "folder" || by === "source" ? groups.data.filter((group) => group.clips > 0 || by === "folder") : groups.data;
  return <div className="board">{shown.map((group) => <Column key={group.key} group={group} by={by} query={query} tools={tools} pictures={pictures} now={now}
    peekId={peekId} sel={sel} picking={picking} onPick={onPick} />)}</div>;
}
function columnName(group: ClipGroup, by: ClipGroupBy, tools: ClipTools): string {
  if (by === "folder") return folderLabel(group.key);
  if (by === "category") return group.key ? tools.cats.name(group.key) : "No category yet";
  if (by === "date") return DATE_GROUPS[group.key] ?? group.name;
  if (by === "status") return group.key === "unread" ? "Unread" : "Read";
  return group.name || "No source";
}
function Column({ group, by, query, tools, pictures, now, peekId, sel, picking, onPick }: {
  group: ClipGroup; by: ClipGroupBy; query: ClipQuery; tools: ClipTools; pictures: boolean; now: number; peekId: string | null; sel: ReadonlySet<string>; picking: boolean; onPick: (card: ClipCard) => void;
}) {
  const list = useClipList({ ...query, group: { by, key: group.key } }, FIRST);
  const [over, setOver] = useState(false);
  const name = columnName(group, by, tools);
  const takes = () => currentDrag()?.kind === "clip" && !tools.readOnly;
  const drop = () => {
    const what = currentDrag();
    if (!what || !tools.vaultId) return;
    if (by === "folder") void moveClips(tools.vaultId, what.ids, group.key, null);
    else if (by === "category") void setCategory(tools.vaultId, what.ids, group.key || null, name);
    else if (by === "status") void markClips(tools.vaultId, what.ids, group.key === "read");
    else toast(by === "date" ? "The day a clip was saved cannot be changed by dragging." : "A clip takes its source from the page it came from.");
  };
  // A folder's column takes the colour of the category its clips were filed under last.
  const folderCategory = useTree().data?.folders.find((folder) => by === "folder" && folder.path === group.key)?.categoryId ?? null;
  const tone = by === "category" ? tools.cats.tone(group.key || null) : by === "folder" ? tools.cats.tone(folderCategory) : "none";
  const left = list.total - list.items.length;
  return <section className={cx("col", "cat-" + tone, over && "drop")} aria-label={`${name}, ${count(group.clips, "clip")}`}
    onDragOver={(event) => { if (takes()) { event.preventDefault(); event.dataTransfer.dropEffect = "move"; if (!over) setOver(true); } }}
    onDragLeave={(event) => { if (!event.currentTarget.contains(event.relatedTarget as Node | null)) setOver(false); }}
    onDrop={(event) => { event.preventDefault(); setOver(false); drop(); }}>
    <div className="col-h"><span className="trunc" dir="auto">{name}</span><span className="n">{group.clips.toLocaleString("en")}</span></div>
    <div className="col-b">
      {list.loading && <LoadingRows count={Math.min(3, group.clips || 1)} label={"Reading " + name} />}
      {list.error && !list.items.length && <div className="empty-s" role="alert">{list.error.message}</div>}
      {list.items.map((card, index) => { const state: ItemState = { index, open: card.id === peekId, picked: sel.has(card.id), selecting: picking };
        return <div key={card.id} className={cx("bcard", stateClass(card, state))} {...itemProps(card, tools, state, onPick)} {...bidi(card)} aria-label={card.title}>
          {pictures && card.picture && <div className="pic sm clipped"><Thumb card={card} /></div>}
          <div className="grow"><h3 dir="auto"><ProtectedMark card={card}/>{card.title}</h3><div className="meta" dir="ltr">{card.own ? "written" : "saved"} {savedOn(card.savedAt, now)}{by !== "folder" && <span dir="auto">· {folderLabel(card.folder)}</span>}</div></div>
          {!card.read && <UnreadTab />}{picking && <Checkbox label={`Select ${card.title}`} on={sel.has(card.id)} onChange={() => onPick(card)} />}</div>; })}
      {left > 0 && <button type="button" className="col-more" disabled={list.busy} onClick={() => void list.more()}>{list.busy ? "Loading" : `Show ${Math.min(left, FIRST).toLocaleString("en")} more`}</button>}
      {list.moreProblem && <div className="empty-s" role="alert">{list.moreProblem}</div>}
      {!list.loading && !list.items.length && !list.error && <div className="empty-s">{tools.readOnly || (by !== "folder" && by !== "category" && by !== "status") ? "Nothing here" : "Drop here"}</div>}
    </div></section>;
}

/* ---------- table ---------- */
// Drawn as one table for the reader and for assistive technology, but built from a head and parts of 40
// rows, each a small table with the same fixed columns, so that parts far from the window can be skipped.
const WIDTH: Record<string, string | number> = { minutes: 76, tags: "19%", saved: 112, category: "14%", title: "36%" };
function Columns({ hide, picking }: { hide: string; picking: boolean }) {
  return <colgroup>{picking && <col style={{ width: 44 }} />}<col style={{ width: WIDTH.title }} />{COLUMNS.filter(([id]) => !hide.includes(id)).map(([id]) => <col key={id} style={{ width: WIDTH[id] }} />)}</colgroup>;
}
const TableRow = memo(function TableRow({ card, tools, index, open, picked, selecting, pictures, onPick, hide }: RowProps & { hide: string }) {
  const state: ItemState = { index, open, picked, selecting };
  return <tr role="row" aria-rowindex={index + 2} className={stateClass(card, state)} {...itemProps(card, tools, state, onPick)} aria-label={card.title}>
    {selecting && <td role="cell" className="c0"><Checkbox label={`Select ${card.title}`} on={!!picked} onChange={() => onPick?.(card)} /></td>}
    <td role="cell" className="t">{!card.read && <UnreadTab />}<span className="thumb">{pictures && <Thumb card={card} />}</span><bdi lang={card.rtl ? "ar" : undefined}><ProtectedMark card={card}/>{card.title}</bdi></td>
    {COLUMNS.filter(([id]) => !hide.includes(id)).map(([id]) => <td role="cell" key={id} className={id === "minutes" ? "num" : undefined}>
      {id === "folder" ? <span dir="auto">{folderLabel(card.folder)}</span>
        : id === "category" ? (card.categoryId ? <span className={"chip cat cat-" + tools.cats.tone(card.categoryId)} dir="auto">{tools.cats.name(card.categoryId)}</span> : <Suggestion card={card} tools={tools} />)
          : id === "tags" ? card.tags.map((tag) => <span key={tag}><Tag name={tag} />{" "}</span>)
            : id === "saved" ? dateOf(card.savedAt) : `${card.minutes} min`}</td>)}
  </tr>;
});
export const TableView = memo(function TableView({ items, total, look, tools, marks, onPick, onSort, at }: {
  items: ClipCard[]; total: number; look: Look; tools: ClipTools; marks: Marks; onPick: (card: ClipCard) => void; onSort: (sort: ClipSort) => void; at?: number | null;
}) {
  const first = useFirst(items.length, at);
  const columns = COLUMNS.filter(([id]) => !look.hide.includes(id));
  const sortOf: Record<string, ClipSort | undefined> = { title: "title", saved: "new", minutes: "minutes" };
  const head = (id: string, label: string) => {
    const sort = sortOf[id], on = sort && (look.sort === sort || (sort === "new" && look.sort === "old"));
    return <th key={id} role="columnheader" className={id === "minutes" ? "num" : undefined} aria-sort={on ? (look.sort === "old" ? "ascending" : id === "saved" ? "descending" : "ascending") : undefined}>
      {sort ? <button type="button" onClick={() => onSort(sort === "new" && look.sort === "new" ? "old" : sort)}>{label}{on && <Icon name={look.sort === "old" ? "chevU" : "chevD"} size={12} />}</button> : label}</th>;
  };
  const hide = look.hide.join();
  return <div className="tblwrap" role="table" aria-label="Clips" aria-rowcount={total + 1}>
    <div className="tblhead" role="rowgroup"><table className="tbl" role="presentation"><Columns hide={hide} picking={marks.picking} />
      <thead role="presentation"><tr role="row" aria-rowindex={1}>{marks.picking && <th className="c0" role="columnheader"><span className="sr">Selected</span></th>}{head("title", "Title")}{columns.map(([id, label]) => head(id, label))}</tr></thead></table></div>
    {partsOf(items.length, 20).map(([from, to]) => <Part key={from} kind="row" items={items} from={from} to={to} tools={tools} marks={marks} pictures={look.pictures} onPick={onPick} now={0} hide={hide} first={first(from, to, 20)} whole={items.length <= WHOLE} />)}</div>;
});

/* ---------- timeline ---------- */
const dayOf = (card: ClipCard, now: number): string => {
  if (card.savedAt === null) return "earlier";
  const days = daysAgo(card.savedAt, now);
  if (days <= 0) return "today";
  if (days === 1) return "yesterday";
  const weekday = (new Date(now * 1000).getDay() + 6) % 7; // days since Monday
  return days <= weekday ? "this_week" : days <= weekday + 7 ? "last_week" : "earlier";
};
const TimelineRow = memo(function TimelineRow({ card, tools, index, open, picked, selecting, pictures, onPick, now = 0 }: RowProps) {
  const state: ItemState = { index, open, picked, selecting };
  return <div className={cx("tl-item", stateClass(card, state))} {...itemProps(card, tools, state, onPick)} aria-label={card.title}>
    <span className="time">{card.minutes} min</span>{pictures && card.picture && <div className="pic sm clipped"><Thumb card={card} /></div>}
    <div className="grow" {...bidi(card)}><h3 dir="auto"><ProtectedMark card={card}/>{card.title}</h3><p dir="auto">{card.excerpt}</p>
      <div className="meta" dir="ltr"><span dir="auto">{folderLabel(card.folder)}</span><span className="sep">·</span><span>{card.own ? "written" : "saved"} {savedOn(card.savedAt, now)}</span><Suggestion card={card} tools={tools} /></div></div>
    {!card.read && <UnreadTab />}{selecting && <Checkbox label={`Select ${card.title}`} on={!!picked} onChange={() => onPick?.(card)} />}</div>;
});
export const Timeline = memo(function Timeline({ items, query, tools, marks, onPick, pictures, now, at }: {
  items: ClipCard[]; query: ClipQuery; tools: ClipTools; marks: Marks; onPick: (card: ClipCard) => void; pictures: boolean; now: number; at?: number | null;
}) {
  const first = useFirst(items.length, at);
  // The hub knows how many clips each day holds in all; the list only knows what is loaded.
  const totals = useLoad((vaultId) => clips.clipsGroups({ vaultId, query, by: "date" }), [JSON.stringify(query), useVersion("clips")]).data;
  const days: { key: string; rows: [ClipCard, number][] }[] = [];
  items.forEach((card, index) => { const key = dayOf(card, now); let day = days[days.length - 1]; if (!day || day.key !== key) days.push(day = { key, rows: [] }); day.rows.push([card, index]); });
  return <div className="tl">{days.map((day, at) => { const all = totals?.find((group) => group.key === day.key);
    const number = all?.clips ?? day.rows.length, minutes = all?.minutes ?? day.rows.reduce((sum, [card]) => sum + card.minutes, 0);
    return <section className="tl-day" key={day.key + at} aria-label={DATE_GROUPS[day.key]}><h2>{DATE_GROUPS[day.key]}<small>{count(number, "clip")}, {minutes.toLocaleString("en")} min</small></h2>
      <div className="tl-list">{partsOf(day.rows.length, 20, day.rows[0]![1]).map(([from, to]) =>
        <Part key={from} kind="day" items={items} from={from} to={to} tools={tools} marks={marks} pictures={pictures} onPick={onPick} now={now} first={first(from, to, 20)} whole={items.length <= WHOLE} />)}</div></section>; })}</div>;
});

import { UnreadTab } from "../../ui/UnreadTab";
import { sessionMap } from "../../api/session.ts";
// Search over every clip and every article of the open vault: search words (tag:, folder:, feed:, is:, in:,
// "phrases"), a choice of where to look, saved searches, and results that load while scrolling.
import { memo, useCallback, useEffect, useMemo, useRef, useState } from "react";
import type { ReactNode, RefObject } from "react";
import { errorText, pages as pager, search as searchApi, toCommandError } from "../../api/index.ts";
import type { CommandError, Pager, SavedSearch, SearchHit, SearchPage as Answer, SearchScope, SearchWordHelp, Segment } from "../../api/index.ts";
import { Crumb, StatusItem, pages as pageRegistry, shell, shellStore, useKeys, usePage, usePageTitle } from "../../shell/index";
import type { PageProps } from "../../shell/index";
import { Button, Chip, EmptyState, ErrorState, Field, Icon, InfiniteList, LoadingRows, Pic, cx, listCount, openMenu, toast } from "../../ui/index";
import { ARTICLE, CLIP, ago, folderName } from "../feeds/actions";
import { onChange, useSession } from "../feeds/data.ts";
import { Locked, Windowed, piecesOf } from "../feeds/parts";
import { addWord, loadSaved, removeWord, sameSearch, wordText } from "./model.ts";
import type { SavedApi, SearchDraft } from "./model.ts";

export interface SearchParams { q: string; scope: SearchScope }
const SCOPES: readonly { id: SearchScope; label: string }[] = [{ id: "everything", label: "Everything" }, { id: "clips", label: "Clips" }, { id: "articles", label: "Articles" }];

/* ---------- results that stay while the tab is behind ---------- */
interface Found { pager: Pager<SearchHit>; meta: Pick<Answer, "clips" | "articles" | "words"> | null; error: CommandError | null; ready: boolean }
const cache = sessionMap<string, Found>();
// How many results each search showed. What was found goes when a protected folder locks (it may hold its
// clips); the number stays, so the search is read again to the same length and the reader keeps the place.
const lengths = sessionMap<string, number>(() => true);
function foundFor(vaultId: string, text: string, scope: SearchScope): Found {
  const key = JSON.stringify([vaultId, text, scope]);
  let found = cache.get(key);
  if (!found) {
    const made: Found = { meta: null, error: null, ready: false, pager: pager(async (cursor) => {
      const answer = await searchApi.searchPage({ vaultId, text, scope, cursor, limit: cursor === null ? Math.min(200, Math.max(20, lengths.get(key) ?? 0)) : 20 });
      lengths.delete(key); lengths.set(key, (cursor === null ? 0 : made.pager.items.length) + answer.items.length);
      if (lengths.size > 12) lengths.delete(lengths.keys().next().value as string);
      made.meta = { clips: answer.clips, articles: answer.articles, words: answer.words };
      return answer;
    }) };
    cache.set(key, found = made);
    while (cache.size > 6) cache.delete(cache.keys().next().value as string);
  }
  return found;
}

const Marked = ({ parts }: { parts: Segment[] }) => <>{parts.map((part, i) => part.hit ? <mark key={i}>{part.text}</mark> : part.text)}</>;
/** Opens what was found: a tab for it comes to the front, or a new one opens. */
export function openHit(kind: "clip" | "article", id: string, newTab = false) {
  const view = kind === "clip" ? CLIP : ARTICLE;
  if (!pageRegistry.get(view)) { toast("Clips cannot be opened in this build yet."); return; }
  shell.open(view, { id }, { newTab });
}

/** The rows of what was found. They draw again only when more arrive, not on every letter typed above them. */
const Results = memo(function Results({ hits, clips, articles, host, input, more, keepKey }: { hits: SearchHit[]; clips: number; articles: number; host: RefObject<HTMLDivElement | null>; input: RefObject<HTMLInputElement | null>;
  more: () => Promise<void>; keepKey: string }) {
  const focusHit = (index: number) => { const el = host.current?.querySelector<HTMLElement>(`[data-idx="${index}"]`); el?.focus(); return !!el; };
  const [pin, setPin] = useState(0);
  const pieces = piecesOf(hits.length, 40, (index) => hits[index]!.kind);
  return <Windowed pieces={pieces} keepKey={keepKey} pin={pin} estimate={(piece) => (piece.to - piece.from) * 90} render={(piece) => { const rows: ReactNode[] = [];
  hits.slice(piece.from, piece.to).forEach((hit, offset) => {
    const index = piece.from + offset;
    if (offset === 0 && (piece as { first?: boolean }).first) {
      rows.push(<div className="res-h" key={"h" + hit.kind} role="presentation"><Icon name={hit.kind === "clip" ? "clip" : "feed"} size={14} />{hit.kind === "clip" ? "Clips in your vault" : "Articles from your feeds"}
        <span className="muted">{(hit.kind === "clip" ? clips : articles).toLocaleString("en")}</span></div>);
    }
    rows.push(<button key={hit.kind + hit.id} type="button" className={cx("res", hit.read && "read")} data-idx={index} {...(hit.rtl ? { dir: "rtl", lang: "ar" } : {})} onFocus={() => setPin(index)}
      onClick={(event) => openHit(hit.kind, hit.id, event.ctrlKey || event.metaKey)} onAuxClick={(event) => { if (event.button === 1) openHit(hit.kind, hit.id, true); }}
      onKeyDown={(event) => {
        if (event.key === "ArrowDown") { event.preventDefault(); if (!focusHit(index + 1)) void more(); }
        else if (event.key === "ArrowUp") { event.preventDefault(); if (index === 0) input.current?.focus(); else focusHit(index - 1); }
      }}>
      {hit.picture ? <Pic small clipped={hit.kind === "clip"} src={hit.picture} /> : <span className={cx("pic sm blank", hit.kind === "clip" && "clipped")}><Icon name={hit.kind === "clip" ? "clip" : "feed"} /></span>}
      <span className="rb"><h3><Marked parts={hit.title} /></h3><p><Marked parts={hit.snippet} /></p>
        <span className="meta" dir="ltr"><span dir="auto">{hit.kind === "clip" ? folderName(hit.place) : hit.place}</span>{hit.at !== null && <><span className="sep">·</span><span>{hit.kind === "clip" ? "saved " : ""}{ago(hit.at)}</span></>}
          <span className="sep">·</span><span>{hit.minutes} min</span>{hit.tags.slice(0, 4).map((tag) => <span className="tag" key={tag} dir="auto">#{tag}</span>)}</span></span>{!hit.read && <UnreadTab />}</button>);
  });
  return rows; }} />;
});

export function SearchPage({ params }: PageProps<SearchParams>) {
  const page = usePage(), session = useSession();
  usePageTitle(params.q.trim() ? `Search: ${params.q.trim()}` : "Search");
  const vault = session?.state === "open" ? session.vault : null, vaultId = vault?.id ?? null;
  const [typed, setTyped] = useState(params.q);
  const input = useRef<HTMLInputElement>(null), host = useRef<HTMLDivElement>(null);
  useEffect(() => { setTyped(params.q); }, [params.q]);
  useEffect(() => { if (typed === params.q) return; const timer = setTimeout(() => page.setParams({ q: typed }), 200); return () => clearTimeout(timer); }, [typed, params.q, page]);
  const text = params.q.trim(), scope = SCOPES.some((item) => item.id === params.scope) ? params.scope : "everything";

  const [, redraw] = useState(0);
  const found = useMemo(() => vaultId && text ? foundFor(vaultId, text, scope) : null, [vaultId, text, scope]);
  const more = useCallback(async () => {
    if (!found) return;
    try { await found.pager.more(); found.error = null; } catch (reason) { found.error = toCommandError(reason); }
    found.ready = true;
    redraw((n) => n + 1);
  }, [found]);
  useEffect(() => { if (found && !found.ready) void more(); }, [found, more]);
  // What was found may have changed: read the same number of results again.
  useEffect(() => onChange((kinds) => {
    if (!found || !found.ready || !(kinds.has("clips") || kinds.has("articles") || kinds.has("folders") || kinds.has("tags"))) return;
    const want = found.pager.items.length;
    void (async () => {
      let meta: Found["meta"] = null;
      const next = pager<SearchHit>(async (cursor) => { const answer = await searchApi.searchPage({ vaultId: vaultId!, text, scope, cursor, limit: cursor === null ? Math.min(200, Math.max(20, want)) : 20 });
        meta = { clips: answer.clips, articles: answer.articles, words: answer.words }; found.meta = meta; return answer; });
      const before = found.meta;
      try { await next.more(); } catch { found.meta = before; return; }
      found.pager = next; found.error = null;
      redraw((n) => n + 1);
    })();
  }), [found, vaultId, text, scope]);

  const [help, setHelp] = useState<SearchWordHelp[]>([]);
  useEffect(() => { if (!vaultId) { setHelp([]); return; } let current = true; void searchApi.searchWords({ vaultId }).then((got) => { if (current) setHelp(got); }, () => {}); return () => { current = false; }; }, [vaultId]);
  // Saved searches are kept in the vault's own database, so they are encrypted with it and come back after a restart.
  const savedApi = useMemo<SavedApi | null>(() => vaultId ? { list: () => searchApi.searchesList({ vaultId }), save: (draft) => searchApi.searchSave({ vaultId, ...draft }),
    remove: (id) => searchApi.searchDelete({ vaultId, id }) } : null, [vaultId]);
  const [saved, setSaved] = useState<SavedSearch[]>([]);
  useEffect(() => {
    setSaved([]);
    if (!vaultId || !savedApi) return;
    let current = true;
    void loadSaved(vaultId, savedApi, shellStore()).then((got) => { if (current) setSaved(got); }, () => {});
    return () => { current = false; };
  }, [vaultId, savedApi]);
  const mine: SearchDraft = { text, scope }, kept = saved.find((item) => sameSearch(item, mine)), isSaved = !!kept;
  const keep = (work: Promise<SavedSearch[]>, done: string) => { void work.then((got) => { setSaved(got); toast(done); }, (reason: unknown) => toast(errorText(reason), { bad: true })); };

  const setText = (next: string) => { setTyped(next); page.setParams({ q: next }); };
  const focusHit = (index: number) => { const el = host.current?.querySelector<HTMLElement>(`[data-idx="${index}"]`); el?.focus(); return !!el; };
  useKeys({ "/": () => { input.current?.focus(); input.current?.select(); } });

  if (!session) return <div className="content sr-page"><LoadingRows label="Opening" /></div>;
  if (!vaultId || !vault) return <div className="content sr-page"><Locked session={session} what="Search" /></div>;

  const hits = found?.pager.items ?? [], total = found?.pager.total ?? 0, words = found?.meta?.words ?? [];
  const top = <div className="search-top">
    <Field ref={input} icon="search" label="Search articles and clips" placeholder="Search articles and clips" autoComplete="off" data-autofocus="" autoFocus value={typed}
      onChange={(event) => setTyped(event.target.value)} onKeyDown={(event) => { if (event.key === "ArrowDown" && focusHit(0)) event.preventDefault(); if (event.key === "Enter") setText(typed); }} />
    <div className="ops"><div className="seg" role="group" aria-label="Where to search">{SCOPES.map((item) =>
      <button key={item.id} type="button" aria-pressed={scope === item.id} onClick={() => page.setParams({ scope: item.id })}>{item.label}</button>)}</div>
      {help.length > 0 && <span className="muted narrow">Narrow with</span>}
      {help.map((item) => <button key={item.key} type="button" className="chip" data-tip={item.values.length > 1 ? "Choose a value to add to the search" : "Add to the search"} aria-haspopup={item.values.length > 1 ? "menu" : undefined}
        onClick={(event) => {
          const add = (value: string) => { setText(addWord(typed, value)); input.current?.focus(); };
          const make = (value: string) => wordText({ key: item.key, value });
          if (item.values.length > 1) openMenu(event.currentTarget, [{ head: item.key === "phrase" ? "Exact words" : item.key + ":" }, ...item.values.map((value) => ({ label: value, run: () => add(make(value)) }))], { label: "Narrow with " + item.key });
          else if (item.key === "phrase") {
            // Two quotes with the caret between them, ready for the exact words.
            const next = (typed.trimEnd() + ' ""').trimStart();
            setTyped(next);
            requestAnimationFrame(() => { input.current?.focus(); input.current?.setSelectionRange(next.length - 1, next.length - 1); });
          } else add(item.example);
        }}>{item.example}</button>)}
      <span className="sp" />
      {text && savedApi && <Button size="sm" kind="quiet" icon="bookmark" on={isSaved} aria-pressed={isSaved} data-tip={isSaved ? "Remove this saved search" : "Kept in this vault"}
        onClick={() => kept ? keep(savedApi.remove(kept.id), "Removed the saved search.") : keep(savedApi.save(mine), "Saved this search.")}>{isSaved ? "Saved" : "Save search"}</Button>}</div>
    {saved.length > 0 && <div className="ops saved" role="group" aria-label="Saved searches"><span className="muted"><Icon name="bookmark" size={13} />Saved</span>
      {saved.map((item) => <Chip key={item.id} on={sameSearch(item, mine)} onClick={() => { setTyped(item.text); page.setParams({ q: item.text, scope: item.scope }); }}
        onRemove={() => savedApi && keep(savedApi.remove(item.id), "Removed the saved search.")} removeLabel={`Remove the saved search ${item.text}`}>
        <span dir="auto">{item.text}</span>{item.scope !== "everything" && <span className="muted"> in {item.scope}</span>}</Chip>)}</div>}
    {words.length > 0 && <div className="ops read" role="group" aria-label="How the search was read"><span className="muted">Read as</span>
      {words.map((word) => <Chip key={word.key + word.value} kind={word.valid ? undefined : "warn"} icon={word.valid ? undefined : "warn"} title={word.valid ? undefined : "This word means nothing here, so it was ignored"}
        onRemove={() => setText(removeWord(typed, word))} removeLabel={`Remove ${wordText(word)}`}><span className="mono" dir="auto">{wordText(word)}</span>{!word.valid && " ignored"}</Chip>)}</div>}
  </div>;

  let body: ReactNode;
  if (!text) body = <div className="empty-s wide">Type a word to search every article and every clip in the <b dir="auto">{vault.name}</b> vault, title and text.</div>;
  else if (!found || !found.ready) body = <LoadingRows count={8} label="Searching" />;
  else if (found.error && !hits.length) body = <ErrorState title="The search did not work" message={found.error.message} detail={found.error.code} onRetry={() => { found.ready = false; found.pager.reset(); void more(); redraw((n) => n + 1); }} />;
  else if (!total) body = <EmptyState icon="search" title="Nothing matches" actions={scope !== "everything" ? <Button onClick={() => page.setParams({ scope: "everything" })}>Search everything</Button> : undefined}>
    Try fewer words, or remove a search word such as <span className="mono">tag:</span>.</EmptyState>;
  else body = <><div className="res-count" role="status">{listCount(hits.length, total, "results")}</div>
    <Results hits={hits} clips={found.meta?.clips ?? 0} articles={found.meta?.articles ?? 0} host={host} input={input} more={more} keepKey={`search:${page.tabId}:${text}:${scope}`} /></>;

  return <div className="content sr-page">
    <Crumb><Icon name="search" size={14} /><b>Search</b></Crumb>
    <div ref={host} className="sr-host">
      <InfiniteList keepKey={`search:${page.tabId}:${text}:${scope}`} shown={hits.length} total={found?.ready ? total : 0} noun="results" onMore={more} problem={found?.error && hits.length ? found.error.message : null}>
        <div className="search">{top}<div aria-live="polite" aria-busy={!!text && !found?.ready}>{body}</div></div></InfiniteList></div>
    {text && found?.ready && <StatusItem>{listCount(hits.length, total, "results")}</StatusItem>}
  </div>;
}

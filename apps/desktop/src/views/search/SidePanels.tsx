// Two tabs of the left sidebar: a quick search, and what was kept for later or starred.
import { useEffect, useState } from "react";
import { articles as articlesApi, search as searchApi } from "../../api/index.ts";
import type { ArticleCard, SearchHit } from "../../api/index.ts";
import { curLoc, shell, useLayout } from "../../shell/index";
import { Button, Field, LoadingRows, Tree } from "../../ui/index";
import type { TreeNode } from "../../ui/index";
import { ARTICLE, SEARCH, articleMenu, openArticle, openScope } from "../feeds/actions";
import { useChanged, useVaultId } from "../feeds/data.ts";
import { openMenu } from "../../ui/index";
import { openHit } from "./SearchPage";

const LOCKED = <div className="empty-s">Shows when a vault is open and unlocked.</div>;

export function SearchPanel() {
  const vaultId = useVaultId();
  const [text, setText] = useState(""), [found, setFound] = useState<{ text: string; hits: SearchHit[]; total: number } | null>(null);
  const version = useChanged(["clips", "articles"]), typed = text.trim();
  useEffect(() => {
    if (!vaultId || !typed) { setFound(null); return; }
    let current = true;
    const timer = setTimeout(() => void searchApi.searchPage({ vaultId, text: typed, limit: 12 }).then((got) => { if (current) setFound({ text: typed, hits: got.items, total: got.total }); },
      () => { if (current) setFound({ text: typed, hits: [], total: 0 }); }), 180);
    return () => { current = false; clearTimeout(timer); };
  }, [vaultId, typed, version]);
  if (!vaultId) return LOCKED;
  const nodes = (found?.hits ?? []).map((hit): TreeNode => ({ id: hit.kind + ":" + hit.id, label: hit.title.map((part) => part.text).join(""), icon: hit.kind === "clip" ? "clip" : "file", className: hit.read ? "" : "unread" }));
  const everything = () => shell.open(SEARCH, { q: typed, scope: "everything" });
  return <><form className="sp-find" onSubmit={(event) => { event.preventDefault(); if (typed) everything(); }}>
    <Field icon="search" label="Search articles and clips" placeholder="Search articles and clips" value={text} autoComplete="off" onChange={(event) => setText(event.target.value)} /></form>
    {!typed ? <div className="empty-s">Type a word. Enter opens the full search.</div> : !found || found.text !== typed ? <LoadingRows count={4} label="Searching" />
      : <><Tree label="Results" nodes={nodes} open={{}} onToggle={() => {}} empty={<div className="empty-s">Nothing matches.</div>}
        onOpen={(node, how) => { const at = node.id.indexOf(":"); openHit(node.id.slice(0, at) as "clip" | "article", node.id.slice(at + 1), how.newTab); }} />
        {found.total > found.hits.length && <div className="sp-more"><Button size="sm" kind="quiet" onClick={everything}>All {found.total.toLocaleString("en")} results</Button></div>}</>}</>;
}

export function MarksPanel() {
  const vaultId = useVaultId(), version = useChanged(["articles", "feeds"]);
  const [lists, setLists] = useState<{ later: ArticleCard[]; laterTotal: number; starred: ArticleCard[]; starredTotal: number } | null>(null);
  const selected = useLayout((l) => { const at = curLoc(l); return at.view === ARTICLE ? String(at.params.id) : at.peek?.view === ARTICLE ? String(at.peek.params.id) : null; });
  useEffect(() => {
    if (!vaultId) { setLists(null); return; }
    let current = true;
    const page = (kind: "later" | "starred") => articlesApi.articlesPage({ vaultId, limit: 30, query: { scope: { kind } } });
    void Promise.all([page("later"), page("starred")]).then(([later, starred]) => { if (current) setLists({ later: later.items, laterTotal: later.total, starred: starred.items, starredTotal: starred.total }); }, () => {});
    return () => { current = false; };
  }, [vaultId, version]);
  if (!vaultId) return LOCKED;
  if (!lists) return <LoadingRows count={5} label="Reading" />;
  const part = (label: string, kind: "later" | "starred", cards: ArticleCard[], total: number, empty: string) => <>
    <div className="sec"><span className="sec-t plain">{label}</span></div>
    <Tree label={label} nodes={cards.map((card): TreeNode => ({ id: card.id, label: card.title, icon: "file", className: card.read ? "" : "unread" }))} open={{}} onToggle={() => {}} selected={selected}
      empty={<div className="empty-s">{empty}</div>} onOpen={(node, how) => openArticle(node.id, how)}
      onMenu={(node, at) => { const card = cards.find((item) => item.id === node.id); if (card) openMenu(at, articleMenu(card, null), { label: card.title }); }} />
    {total > cards.length && <div className="sp-more"><Button size="sm" kind="quiet" onClick={() => openScope({ kind })}>All {total.toLocaleString("en")}</Button></div>}</>;
  return <>{part("Read later", "later", lists.later, lists.laterTotal, "Nothing waiting. Press L on an article.")}{part("Starred", "starred", lists.starred, lists.starredTotal, "No stars yet. Press S on an article.")}</>;
}

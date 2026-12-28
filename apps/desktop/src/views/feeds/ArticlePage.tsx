// One article, in the wide side page of a list or in a tab of its own: the text as the feed gave it, its
// properties, and what can be done with it (clip to a folder, read later, star, read state, the original).
import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { app, articles as articlesApi, toCommandError } from "../../api/index.ts";
import type { ArticleCard, ArticleDocument, CommandError } from "../../api/index.ts";
import { Crumb, PageActions, RightPanel, StatusItem, useKeys, useOpen, usePage, usePageTitle } from "../../shell/index";
import type { PageProps } from "../../shell/index";
import { Button, Chip, ErrorState, Icon, IconButton, LoadingRows, cx, openMenu, say } from "../../ui/index";
import { ago, articleKeys, articleMenu, categoryName, clipArticle, clipMenu, folderName, noteRead, onArticlePatch, openClip, openOriginal, openScope, setFlag, setRead, swatchOf } from "./actions";
import { cleanArticle } from "./clean.ts";
import { onChange, useLib, useSession } from "./data.ts";
import { peekLists } from "./lists.ts";
import { Fav, Locked } from "./parts";

export interface ArticleParams { id: string }

function useArticle(vaultId: string | null, id: string) {
  const [state, setState] = useState<{ id: string; doc: ArticleDocument | null; error: CommandError | null }>({ id, doc: null, error: null });
  const [round, setRound] = useState(0);
  useEffect(() => {
    if (!vaultId) return;
    let current = true;
    void articlesApi.articleGet({ vaultId, id, markRead: true }).then((doc) => {
      if (!current) return;
      setState({ id, doc: { ...doc, card: { ...doc.card, read: true } }, error: null });
      noteRead(id);
    }, (reason: unknown) => { if (current) setState({ id, doc: null, error: toCommandError(reason) }); });
    return () => { current = false; };
  }, [vaultId, id, round]);
  // What a button or a key changed shows here at once.
  useEffect(() => onArticlePatch((changed, change) => setState((now) => changed === now.id && now.doc ? { ...now, doc: { ...now.doc, card: { ...now.doc.card, ...change } } } : now)), []);
  return { ...(state.id === id ? state : { id, doc: null, error: null }), reload: () => setRound((n) => n + 1) };
}

export function ArticlePage({ params, place }: PageProps<ArticleParams>) {
  const page = usePage(), session = useSession(), lib = useLib();
  const vaultId = session?.state === "open" ? session.vault?.id ?? null : null;
  const { doc, error, reload } = useArticle(vaultId, params.id);
  const card = doc?.card ?? null;
  usePageTitle(card?.title);
  const scroller = useRef<HTMLDivElement>(null);
  const pictures = lib.app?.pictures ?? true;
  const clean = useMemo(() => doc?.content ? cleanArticle(doc.content, doc.card.title, document, location.origin) : null, [doc?.content, doc?.card.title]);
  const [kept, setKept] = useOpen("props:article", false);
  const propsOpen = lib.app?.propertiesDefault === "open" ? true : lib.app?.propertiesDefault === "closed" ? false : kept;
  const [override, setOverride] = useState<boolean | null>(null);
  useEffect(() => { setOverride(null); scroller.current?.scrollTo({ top: 0 }); }, [params.id]);
  const open = override ?? propsOpen;

  // The article after this one: from the list beside it, or the newest unread one.
  const [after, setAfter] = useState<ArticleCard | null>(null);
  const version = useChangedArticles();
  useEffect(() => {
    if (place === "peek") { setAfter(peekLists.get(page.tabId)?.next(params.id) ?? null); return; }
    if (!vaultId) return;
    let current = true;
    void articlesApi.articlesPage({ vaultId, limit: 2, query: { scope: { kind: "all" }, status: "unread" } }).then((got) => { if (current) setAfter(got.items.find((item) => item.id !== params.id) ?? null); }, () => {});
    return () => { current = false; };
  }, [place, page.tabId, params.id, vaultId, version, doc]);
  const goNext = useCallback(() => {
    if (!after) { say(place === "peek" ? "This is the last article here." : "Nothing unread is left."); return; }
    if (place === "peek") peekLists.get(page.tabId)?.go(after.id); else page.go({ id: after.id });
  }, [after, place, page]);

  const targets = doc?.filing.targets ?? [];
  const inList = (event: KeyboardEvent) => place === "peek" && !!(event.target as Element).closest?.("[data-list]");
  useKeys({
    ...articleKeys(event => inList(event) ? null : card), ...(place === "tab" ? { J: goNext } : {}),
    ...Object.fromEntries(Array.from({ length: 9 }, (_, i) => [String(i + 1), (event: KeyboardEvent) => { const to = targets[i]; if (!card || to === undefined || inList(event)) return false; void clipArticle(card, to); }])),
  });

  if (!session) return <div className="content fd-doc"><LoadingRows label="Opening" /></div>;
  if (!vaultId) return <div className="content fd-doc"><Locked session={session} what="Articles" /></div>;
  if (error) return <div className="content fd-doc"><ErrorState title={error.code === "not_found" ? "This article is gone" : "This article could not be shown"}
    message={error.code === "not_found" ? "Its feed was unfollowed, or the article is too old to be kept." : error.message} detail={error.code} onRetry={error.code === "not_found" ? undefined : reload}
    actions={<Button onClick={() => openScope({ kind: "all" })}>All articles</Button>} /></div>;
  if (!doc || !card) return <div className="content fd-doc"><div className="doc" aria-busy="true"><div className="reader"><LoadingRows count={9} label="Reading the article" /></div></div></div>;

  const feed = lib.feeds?.find((item) => item.id === card.feedId), swatch = swatchOf(doc.categoryId, lib.categories), rtl = card.rtl;
  const clipped = card.clipIds.length > 0, suggested = doc.filing.suggested;
  const onProse = (event: React.MouseEvent) => {
    const link = (event.target as Element).closest?.("a[href]");
    if (!link) return;
    event.preventDefault();
    void app.appOpenAddress({ url: link.getAttribute("href")! }).then(() => say("Opened in your browser."), () => {});
  };
  const host = (card.url.match(/^https?:\/\/([^/]+)(\/[^?#]*)?/) ?? []).slice(1, 3).join("").replace(/\/$/, "").slice(0, 46);

  return <div className="content fd-doc">
    {place === "tab" && <Crumb><Icon name="feed" size={14} /><button type="button" onClick={() => openScope({ kind: "all" })}>Articles</button><Icon name="chevR" size={12} />
      <button type="button" dir="auto" onClick={() => openScope({ kind: "feed", id: card.feedId }, { status: "all" })}>{card.feedTitle}</button><Icon name="chevR" size={12} /><b dir="auto">{card.title}</b></Crumb>}
    <PageActions>
      <div className="split"><Button size="sm" kind="primary" icon="clip" data-tip={`Clip to ${folderName(targets[0] ?? "")}`} data-key="1" onClick={() => void clipArticle(card)}>{clipped ? "Clip again" : "Clip"}</Button>
        <button type="button" className="btn sm pri" aria-label="Clip to another folder" aria-haspopup="menu" data-tip="Clip to another folder" onClick={(event) => clipMenu(event.currentTarget, card, targets)}><Icon name="chevD" size={12} /></button></div>
      <span className="vr" />
      <IconButton icon="later" label={card.later ? "Remove from read later" : "Read later"} keys="L" pressed={card.later} onClick={() => void setFlag(card, "later", !card.later)} />
      <IconButton icon="star" label={card.starred ? "Remove star" : "Star"} keys="S" pressed={card.starred} onClick={() => void setFlag(card, "starred", !card.starred)} />
      <IconButton icon="check" label={card.read ? "Mark as unread" : "Mark as read"} keys="M" onClick={() => void setRead(card, !card.read)} />
      <IconButton icon="more" label="More: copy, PDF, print, open original" aria-haspopup="menu" onClick={(event) => openMenu(event.currentTarget, articleMenu(card, null).slice(1), { right: true, label: card.title })} />
    </PageActions>
    <div className="doc" ref={scroller} tabIndex={-1}>
      <article className="reader" {...(rtl ? { dir: "rtl", lang: "ar" } : {})}>
        <h1 className="title">{card.title}</h1>
        <div className={cx("kicker", rtl && "end")} dir="ltr"><Fav name={card.feedTitle} swatch={swatch} /><span dir="auto">{card.feedTitle}</span>
          {card.authors.length > 0 && <><span>·</span><span dir="auto">{card.authors.join(", ")}</span></>}<span>·</span><span>{ago(card.publishedAt)}</span><span>·</span><span>{card.minutes} min read</span></div>
        <section className="props" aria-label="Properties">
          <button type="button" className="props-h" aria-expanded={open} onClick={() => { setOverride(!open); setKept(!open); }}><Icon name={open ? "chevD" : "chevR"} size={12} /><span>Properties</span>
            {!open && <span className="sum">{doc.categoryId && <Chip category={swatch}>{categoryName(doc.categoryId, lib.categories)}</Chip>}
              {suggested !== null && <span>suggested folder: <b dir="auto">{folderName(suggested)}</b></span>}</span>}</button>
          {open && <><div className="props-g">
            <div className="prop"><span className="k"><Icon name="feed" size={14} />Feed</span><span className="v"><button type="button" className="pv" dir="auto" onClick={() => openScope({ kind: "feed", id: card.feedId }, { status: "all" })}>{card.feedTitle}</button></span></div>
            <div className="prop"><span className="k"><Icon name="tag" size={14} />Category</span><span className="v">{doc.categoryId ? <Chip category={swatch}>{categoryName(doc.categoryId, lib.categories)}</Chip> : <span className="muted">None</span>}</span></div>
            <div className="prop"><span className="k"><Icon name="later" size={14} />Published</span><span className="v">{ago(card.publishedAt)}</span></div>
            <div className="prop"><span className="k"><Icon name="eye" size={14} />Reading</span><span className="v">{card.minutes} min</span></div>
            <div className="prop"><span className="k"><Icon name="check" size={14} />State</span><span className="v"><button type="button" className="pv" onClick={() => void setRead(card, !card.read)}>{card.read ? "Read" : "Unread"}</button>
              {card.later && <Chip>later</Chip>}{card.starred && <Chip>starred</Chip>}</span></div>
            <div className="prop"><span className="k"><Icon name="link" size={14} />Address</span><span className="v"><button type="button" className="pv mono" dir="ltr" data-tip="Open the original in your browser" onClick={() => openOriginal(card)}>{host}</button></span></div>
            {clipped && <div className="prop wide"><span className="k"><Icon name="clip" size={14} />Clipped</span><span className="v">{card.clipIds.map((id, i) => <button key={id} type="button" className="pv" onClick={() => openClip(id)}>{card.clipIds.length > 1 ? `Open copy ${i + 1}` : "Open the clip"}</button>)}</span></div>}
          </div>
          {suggested !== null && <div className="suggest"><Icon name="wand" /><span>Suggested folder: <b dir="auto">{folderName(suggested)}</b></span>
            <span className="why">{doc.filing.alike === 1 ? "1 clip there shares" : `${doc.filing.alike} clips there share`} words with this one. Nothing is saved until you choose.</span>
            <Button size="sm" onClick={() => void clipArticle(card, suggested)}>File a copy there</Button><Button size="sm" kind="quiet" onClick={(event) => clipMenu(event.currentTarget, card, targets)}>Other folder</Button></div>}</>}
        </section>
        {clean && clean.html ? <div className={cx("prose", !pictures && "nopics")} onClick={onProse} dangerouslySetInnerHTML={{ __html: clean.html }} />
          : <div className="prose"><p>{card.excerpt}</p><p className="muted note">This feed sends only a summary. The whole article is on the site.</p>
            <p><Button icon="ext" onClick={() => openOriginal(card)}>Open the original</Button></p></div>}
        <div className="endbar" dir="ltr">
          {after ? <button type="button" className="nx" onClick={goNext}><small>Next article <kbd>J</kbd></small><b dir="auto">{after.title}</b></button>
            : <span className="muted grow">{place === "peek" ? "You reached the end of this view." : "Nothing unread is left."}</span>}
          <Button onClick={() => void setRead(card, !card.read)}>{card.read ? "Keep unread" : "Mark as read"}</Button></div>
      </article>
    </div>
    <StatusItem>{card.minutes} min read{clean ? `, ${clean.words.toLocaleString("en")} words` : ""}</StatusItem>
    <RightPanel id="props"><h3>Properties</h3>{[["Feed", card.feedTitle], ["Category", doc.categoryId ? categoryName(doc.categoryId, lib.categories) : "None"], ["Published", ago(card.publishedAt)], ["Reading", card.minutes + " min"],
      ["State", (card.read ? "Read" : "Unread") + (card.later ? ", later" : "") + (card.starred ? ", starred" : "")], ["Address", host]].map(([k, v]) =>
      <div className="rprop" key={k}><span className="k">{k}</span><span className={cx("v", k === "Address" && "mono")} dir="auto">{v}</span></div>)}
      {feed?.problem && <div className="empty-s">This feed needs a fix. You are reading what was saved before.</div>}</RightPanel>
    <RightPanel id="outline"><h3>Outline</h3><div className="ol" {...(rtl ? { dir: "rtl", lang: "ar" } : {})}>
      <button type="button" onClick={() => scroller.current?.scrollTo({ top: 0, behavior: "smooth" })}><b>{card.title}</b></button>
      {clean?.headings.map((heading) => <button key={heading.id} type="button" className={heading.level > 2 ? "l2" : undefined} onClick={() => scroller.current?.querySelector("#" + heading.id)?.scrollIntoView({ behavior: "smooth", block: "start" })}>{heading.text}</button>)}</div>
      <h3>Clips from this article</h3>{clipped ? card.clipIds.map((id, i) => <button key={id} type="button" className="linkrow" onClick={() => openClip(id)}><span className="trunc">{card.clipIds.length > 1 ? `Copy ${i + 1}` : "Open the clip"}</span></button>)
        : <div className="empty-s">Not clipped yet.</div>}</RightPanel>
  </div>;
}

function useChangedArticles() {
  const [version, setVersion] = useState(0);
  useEffect(() => onChange((kinds) => { if (kinds.has("articles")) setVersion((n) => n + 1); }), []);
  return version;
}

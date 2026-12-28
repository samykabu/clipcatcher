// Home: opens on the clips. Clip from an address, continue reading, recent clips, what still waits to be
// read or filed; beside it the one article to read next, what fits the time, and the canvases.
import { useEffect, useRef, useState } from "react";
import type { ReactNode } from "react";
import { app, articles, clips, errorText, home, toCommandError } from "../../api/index";
import type { ArticleCard, CanvasSummary, ClipCard, Features, HomeOverview } from "../../api/index";
import { Crumb, shell, useKeys, usePage, usePageTitle } from "../../shell/index";
import type { PageProps } from "../../shell/index";
import { Banner, Button, EmptyState, ErrorState, Icon, IconButton, Segmented, toast } from "../../ui/index";
import { ClipCardView, Thumb, useClipTools } from "../clips/Card";
import type { ClipTools } from "../clips/Card";
import { PAGES, failed, newNote, openClip, openLibrary } from "../clips/actions";
import { OTHER, has } from "../clips/plugins";
import { touch, useAppSettings, useLoad, useVault, useVersion } from "../clips/vault";
import { count, folderLabel, isWebAddress, nowSeconds, savedOn } from "../clips/words";
import { MINUTES, ago, bounds, todayLine } from "./words.ts";
import type { Minutes } from "./words.ts";

const openArticle = (id: string) => { shell.open(OTHER.article, { id }); };

export function HomePage({ params }: PageProps<{ minutes?: number }>) {
  const page = usePage();
  const { vaultId, name, locked, readOnly, session, problem } = useVault();
  const [settings] = useAppSettings();
  const version = useVersion("home", "clips", "folders", "articles", "feeds", "canvases");
  const overview = useLoad((id) => home.homeOverview({ vaultId: id }), [version]);
  const minutes: Minutes = MINUTES.includes(params.minutes as Minutes) ? params.minutes as Minutes : 20;
  const plan = useLoad((id) => home.homePlan({ vaultId: id, minutes }), [minutes, version]);
  const [features, setFeatures] = useState<Features | null>(null);
  useEffect(() => { let current = true; app.appInfo().then((info) => { if (current) setFeatures(info.features); }, () => {}); return () => { current = false; }; }, []);
  const tools = useClipTools();
  usePageTitle("Home");
  useKeys({ N: () => { if (vaultId && !readOnly) void newNote(vaultId); else return false; } });

  const crumb = <Crumb><Icon name="today" size={14} /><b>Home</b></Crumb>;
  if (locked) return <div className="content">{crumb}<EmptyState icon="lock" title="This vault is locked">Unlock it to see your clips.</EmptyState></div>;
  if (!vaultId) return <div className="content">{crumb}{session && problem
    ? <ErrorState title="The vault could not be opened" message={errorText(problem)} detail={problem.code} />
    : session && session.state !== "open" && session.state !== "opening" && session.state !== "switching"
      ? <EmptyState icon="vault" title="No vault is open">Open or create a vault to see your clips here.</EmptyState>
      : <Skeleton />}</div>;
  const data = overview.data;
  if (!data) return <div className="content">{crumb}{overview.error
    ? <ErrorState title="Home could not be shown" message={errorText(overview.error)} detail={overview.error.code} onRetry={overview.reload} />
    : <Skeleton />}</div>;

  const now = nowSeconds();
  const [first, ...others] = data.continueReading;
  return <div className="content">{crumb}
    {overview.error && <Banner title="Home could not be refreshed" actions={<Button size="sm" onClick={overview.reload}>Try again</Button>}>{errorText(overview.error)}</Banner>}
    <div className="scroll"><div className="home" aria-busy={overview.loading}>
      <div className="home-top">
        <div><h1>Your clips</h1><span className="date">{todayLine(new Date(now * 1000))} · {count(data.clips, "clip")} in the <b dir="auto">{name}</b> vault</span></div>
        <span className="sp" />
        {features?.clipFromAddress && !readOnly && <ClipFromAddress vaultId={vaultId} />}
        {!readOnly && <Button icon="edit" data-tip="Write a note of your own in the vault" data-key="N" onClick={() => void newNote(vaultId)}>New note</Button>}
      </div>
      <div className="home-grid">
        <div className="home-main">
          {data.clips === 0 ? <section className="hsec home-new"><EmptyState icon="clip" title="Your vault is ready for its first clip"
            actions={!readOnly && <Button kind="primary" icon="edit" onClick={() => void newNote(vaultId)}>Write a note</Button>}>
            Clip a page with the ClipCatcher button in your browser{features?.clipFromAddress && !readOnly ? ", paste its address above," : ""} or write a note of your own. Everything you save shows up here.</EmptyState></section> : <>
            {first && <section className="cont" aria-label="Continue reading">
              {settings.pictures && first.picture && <button type="button" className="pic clipped" tabIndex={-1} aria-hidden="true" onClick={() => openClip(first.id)}><Thumb card={first} /></button>}
              <div className="grow"><div className="lab">Continue reading</div>
                <h2><button type="button" dir="auto" lang={first.rtl ? "ar" : undefined} onClick={() => openClip(first.id)}>{first.title}</button></h2>
                <div className="meta"><span dir="auto">{folderLabel(first.folder)}</span><span className="sep">·</span><span>about {first.minutesLeft} of {first.minutes} min left</span></div>
                <div className="prog" role="img" aria-label={`${Math.round(first.progress)} percent read`}><i style={{ width: `${Math.max(0, Math.min(100, first.progress))}%` }} /></div></div>
              <Button onClick={() => openClip(first.id)} aria-label={`Continue reading ${first.title}`}>Continue</Button>
              {others.length > 0 && <div className="cont-more">{others.map((card) => <button key={card.id} type="button" className="lrow" onClick={() => openClip(card.id)}>
                <Icon name="file" size={14} /><span className="tt"><b dir="auto">{card.title}</b></span><span className="r">about {card.minutesLeft} min left</span></button>)}</div>}
            </section>}
            <section className="hsec" aria-label="Recent clips"><div className="h2row"><h2>Recent clips</h2><span className="sp" />
              <Button size="sm" kind="quiet" onClick={() => openLibrary()}>All {count(data.clips, "clip")} <Icon name="arrow" size={14} /></Button></div>
              <div className="cards">{data.recentClips.map((card, index) => <ClipCardView key={card.id} card={card} tools={tools} index={index} pictures={settings.pictures} now={now} />)}</div>
            </section>
            <Waiting data={data} tools={tools} now={now} pictures={settings.pictures} />
          </>}
        </div>
        <div className="home-side">
          <Feeds data={data} vaultId={vaultId} readOnly={readOnly} minutes={minutes} plan={plan.data} onMinutes={(next) => page.setParams({ minutes: next })} now={now} />
          {data.canvases.length > 0 && <section className="hsec" aria-label="Canvases"><div className="h2row"><h2>Canvases</h2></div>
            {data.canvases.map((item) => <button key={item.id} type="button" className="mini" aria-label={`Open canvas ${item.name}`} onClick={() => shell.open(PAGES.canvas, { id: item.id })}>
              <MiniCanvas canvas={item} /><span className="cap"><b className="trunc" dir="auto">{item.name}</b><span className="muted n">{count(item.nodes, "card")}</span></span></button>)}
          </section>}
        </div>
      </div>
    </div></div>
  </div>;
}

/* ---------- clip from an address ---------- */
function ClipFromAddress({ vaultId }: { vaultId: string }) {
  const [url, setUrl] = useState(""), [busy, setBusy] = useState(false), [trouble, setTrouble] = useState<string | null>(null);
  const input = useRef<HTMLInputElement>(null);
  const run = async () => {
    const typed = url.trim(), address = /^[a-z][a-z0-9+.-]*:/i.test(typed) ? typed : typed ? "https://" + typed : "";
    if (!address) { input.current?.focus(); return; }
    if (!isWebAddress(address) || !/^https?:\/\/[^/\s.]+\.[^/\s]+/i.test(address)) { setTrouble("That is not a web address. It should start with http:// or https://."); input.current?.focus(); return; }
    setBusy(true); setTrouble(null);
    try {
      const doc = await clips.clipFromAddress({ vaultId, url: address });
      touch("clips", "folders", "home");
      setUrl("");
      toast(<>Clipped <b dir="auto">{doc.properties.title}</b> to <span dir="auto">{folderLabel(doc.folder)}</span>.</>, { action: ["Open clip", () => openClip(doc.id)] });
    } catch (reason) {
      const error = toCommandError(reason);
      if (error.code === "vault_locked" || error.code === "vault_changed") failed(error);
      else setTrouble(error.code === "offline" ? "The page could not be reached. Check your connection and try again."
        : error.code === "unsupported" ? "This page cannot be clipped from its address. Open it in your browser and clip it there." : errorText(error));
    } finally { setBusy(false); }
  };
  return <form className="clipurl" onSubmit={(event) => { event.preventDefault(); void run(); }}>
    <label className="field"><Icon name="link" /><input ref={input} value={url} onChange={(event) => { setUrl(event.target.value); setTrouble(null); }} placeholder="Paste a page address to clip it"
      aria-label="Page address to clip" aria-invalid={!!trouble} aria-describedby={trouble ? "home-clip-trouble" : undefined} autoComplete="off" spellCheck={false} dir="ltr" disabled={busy} /></label>
    <Button kind="primary" icon="clip" submit disabled={busy} aria-busy={busy}>{busy ? "Clipping" : "Clip"}</Button>
    {trouble && <span className="problem" id="home-clip-trouble" role="alert">{trouble}</span>}
  </form>;
}

/* ---------- waiting for you ---------- */
function Waiting({ data, tools, now, pictures }: { data: HomeOverview; tools: ClipTools; now: number; pictures: boolean }) {
  const { waiting } = data;
  const filtered = (draft: Record<string, unknown>) => { shell.open(PAGES.library, { folder: null, draft, q: "", sel: [], other: false }); };
  return <section className="hsec" aria-label="Waiting for you"><div className="h2row"><h2>Waiting for you</h2>
    <span className="muted">{waiting.toFile.toLocaleString("en")} to file, {waiting.unread.toLocaleString("en")} not read yet</span><span className="sp" />
    {waiting.unread > 0 && <Button size="sm" kind="quiet" onClick={() => filtered({ status: "unread" })}>Open unread <Icon name="arrow" size={14} /></Button>}
    {waiting.toFile > 0 && <Button size="sm" kind="quiet" onClick={() => filtered({ flag: "to_file" })}>Open "To file" <Icon name="arrow" size={14} /></Button>}</div>
    <div className="wait">{waiting.rows.length ? waiting.rows.map((card) => <WaitRow key={card.id} card={card} tools={tools} now={now} pictures={pictures} />)
      : <div className="empty-s">Everything is filed.</div>}</div>
  </section>;
}
function WaitRow({ card, tools, now, pictures }: { card: ClipCard; tools: ClipTools; now: number; pictures: boolean }) {
  const suggested = card.suggestedCategoryId;
  return <div className="lrow" role="group" aria-label={card.title} onContextMenu={(event) => { event.preventDefault(); tools.menu(card, { x: event.clientX, y: event.clientY }); }}>
    <button type="button" className="open" onClick={(event) => tools.open(card, { newTab: event.ctrlKey || event.metaKey })}>
      {pictures && card.picture ? <span className="pic sm clipped"><Thumb card={card} /></span> : <Icon name="file" />}
      <span className="tt"><b dir="auto" lang={card.rtl ? "ar" : undefined}>{card.title}</b><small>In <span dir="auto">{folderLabel(card.folder)}</span>, {card.own ? "written" : "saved"} {savedOn(card.savedAt, now)}</small></span></button>
    {suggested && <><span className="muted sug">Suggested</span>
      <button type="button" className={"chip cat cat-" + tools.cats.tone(suggested)} data-tip="Accept this category" dir="auto"
        aria-label={`Accept the suggested category ${tools.cats.name(suggested)}`} onClick={() => tools.accept(card)}>{tools.cats.name(suggested)} <Icon name="check" size={11} /></button></>}
    {!tools.readOnly && <IconButton icon="arrow" label="Move to a folder" aria-haspopup="menu" onClick={(event) => tools.move(card, event.currentTarget)} />}
  </div>;
}

/* ---------- from your feeds ---------- */
function Feeds({ data, vaultId, readOnly, minutes, plan, onMinutes, now }: {
  data: HomeOverview; vaultId: string; readOnly: boolean; minutes: Minutes; plan: { articles: ArticleCard[]; total: number } | null; onMinutes: (minutes: Minutes) => void; now: number;
}) {
  const next = data.readNext, canRead = has(OTHER.article), canList = has(OTHER.articles);
  const unread = plan?.total ?? data.unreadArticles.length + (next ? 1 : 0);
  const [busy, setBusy] = useState("");
  const act = (name: string, work: () => Promise<void>) => { if (busy) return; setBusy(name); void work().catch(failed).finally(() => setBusy("")); };
  if (!next && !data.unreadArticles.length) return <section className="hsec feeds-side" aria-label="From your feeds"><div className="h2row"><h2>From your feeds</h2></div>
    <p className="quiet-line">Nothing unread. New articles from the feeds you follow show up here.</p>
    {canList && <Button size="sm" kind="quiet" onClick={() => { shell.open(OTHER.articles); }}>Open your feeds <Icon name="arrow" size={14} /></Button>}</section>;
  const fits = plan?.articles ?? [], total = fits.reduce((sum, item) => sum + item.minutes, 0);
  const article = next?.article;
  const clipIt = (item: ArticleCard) => act("clip", async () => {
    const made = await articles.articleClip({ vaultId, id: item.id });
    touch("clips", "folders", "home", "articles");
    const token = made.undo?.token;
    toast(<>Saved a copy to <b dir="auto">{folderLabel(made.folder)}</b>.{made.waiting && " Unlock the folder to read it."}</>, { action: made.waiting ? undefined : ["Open clip", () => openClip(made.clipId)],
      undo: token ? () => { articles.articleClipUndo({ vaultId, token }).then(() => touch("clips", "folders", "home", "articles"), failed); } : undefined });
  });
  const later = (item: ArticleCard) => act("later", async () => {
    await articles.articleFlag({ vaultId, id: item.id, flag: "later", on: true });
    await home.homeSkip({ vaultId, articleId: item.id });
    touch("home", "articles");
    toast("Kept for later.", { undo: () => { articles.articleFlag({ vaultId, id: item.id, flag: "later", on: false }).then(() => touch("home", "articles"), failed); } });
  });
  const skip = (item: ArticleCard) => act("skip", async () => { await home.homeSkip({ vaultId, articleId: item.id }); touch("home"); });
  const title = (item: ArticleCard, children: ReactNode) => canRead ? <button type="button" onClick={() => openArticle(item.id)}>{children}</button> : children;
  return <section className="hsec feeds-side" aria-label="From your feeds">
    <div className="h2row"><h2>From your feeds</h2><span className="sp" /><span className="muted">{unread.toLocaleString("en")} unread</span></div>
    <div className="row time"><span className="muted grow">Time you have</span>
      <Segmented label="Time you have" value={String(minutes) as "10" | "20" | "40"} onChange={(value) => onMinutes(Number(value) as Minutes)}
        options={MINUTES.map((m) => ({ id: String(m) as "10" | "20" | "40", label: `${m} min` }))} /></div>
    {article ? <div className="next" dir={article.rtl ? "rtl" : undefined} lang={article.rtl ? "ar" : undefined}>
      <div className="lab" dir="ltr">Read next<span className="muted"><bdi>{article.feedTitle}</bdi> · {article.minutes} min</span></div>
      <h3 dir="auto">{title(article, article.title)}</h3>
      <div className="why" dir="ltr"><Icon name="wand" /><span>{next.reason}</span></div>
      <div className="acts" dir="ltr">
        {canRead && <Button size="sm" kind="primary" onClick={() => openArticle(article.id)}>Read</Button>}
        {!readOnly && <Button size="sm" icon="clip" disabled={!!busy} onClick={() => clipIt(article)}>{article.clipIds.length ? "Clip again" : "Clip"}</Button>}
        <Button size="sm" kind="quiet" disabled={!!busy} onClick={() => later(article)}>Later</Button>
        <Button size="sm" kind="quiet" icon="skip" disabled={!!busy} onClick={() => skip(article)}>Skip</Button></div></div>
      : <div className="next"><div className="lab">Read next</div><h3>Nothing else is waiting</h3></div>}
    <div className="plan"><div className="row"><b>Fits in {minutes} minutes</b><span className="muted grow end">{plan ? `${count(fits.length, "article")}, ${total} min` : "Working it out"}</span></div>
      <div className="plan-bar" aria-hidden="true">{fits.map((item) => <i key={item.id} style={{ flex: item.minutes }} />)}<span style={{ flex: Math.max(minutes - total, 0) }} /></div>
      {plan && !fits.length && <p className="quiet-line">No unread article is short enough. Try a longer time.</p>}</div>
    <div className="frows" aria-label="More unread articles" role="list">{data.unreadArticles.map((item) => { const inner = <>
      <span className="h-fav" aria-hidden="true">{[...item.feedTitle.trim()][0]?.toUpperCase() ?? ""}</span>
      <span className="tt"><b dir="auto" lang={item.rtl ? "ar" : undefined}>{item.title}</b><small dir="ltr"><bdi>{item.feedTitle}</bdi>{item.publishedAt ? " · " + ago(item.publishedAt, now) : ""}</small></span>
      <span className="r">{item.minutes} min</span></>;
      return <div role="listitem" key={item.id}>{canRead ? <button type="button" className="lrow" onClick={() => openArticle(item.id)}>{inner}</button> : <div className="lrow still">{inner}</div>}</div>; })}
</div>
    {canList && <Button size="sm" kind="quiet" className="all" onClick={() => { shell.open(OTHER.articles); }}>Open all {unread.toLocaleString("en")} unread <Icon name="arrow" size={14} /></Button>}
  </section>;
}

/* ---------- small pieces ---------- */
function MiniCanvas({ canvas }: { canvas: CanvasSummary }) {
  const { nodes, groups } = canvas.thumbnail, box = bounds([...nodes, ...groups]);
  return <svg viewBox={`${box.x - 30} ${box.y - 50} ${box.w + 60} ${box.h + 80}`} preserveAspectRatio="xMidYMid meet" aria-hidden="true"
    style={{ aspectRatio: String((box.w + 60) / (box.h + 80)), maxHeight: 150 }}>
    {groups.map((g, i) => <rect key={"g" + i} x={g.x} y={g.y} width={g.w} height={g.h} rx={14} className="g" />)}
    {nodes.map((n, i) => <rect key={"n" + i} x={n.x} y={n.y} width={n.w} height={n.h} rx={6} className="n" />)}</svg>;
}
function Skeleton() {
  return <div className="scroll" aria-busy="true" aria-label="Loading Home"><div className="home"><div className="home-top"><div><div className="skel" style={{ height: 28, width: 170 }} />
    <div className="skel" style={{ height: 13, width: 300, marginTop: 8 }} /></div></div>
    <div className="home-grid"><div className="home-main"><div className="skel" style={{ height: 120, borderRadius: 12 }} />
      <div className="cards">{Array.from({ length: 3 }, (_, i) => <div className="card" key={i}><div className="pic skel" /><div className="cb" style={{ paddingBottom: 14 }}>
        <div className="skel" style={{ height: 15, width: "86%" }} /><div className="skel" style={{ height: 12, width: "96%", marginTop: 9 }} /><div className="skel" style={{ height: 12, width: "60%", marginTop: 6 }} /></div></div>)}</div></div>
      <div className="home-side"><div className="skel" style={{ height: 320, borderRadius: 12 }} /></div></div></div></div>;
}

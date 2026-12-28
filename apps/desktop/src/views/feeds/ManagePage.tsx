// Manage feeds: the list of followed feeds with their settings and problems, the categories, and
// bringing feeds in from or out to an OPML file.
import { useEffect, useState } from "react";
import { app, categories as categoriesApi, feeds as feedsApi, toCommandError } from "../../api/index.ts";
import type { Category, Feed, OpmlPreview } from "../../api/index.ts";
import { Crumb, PageActions, StatusItem, usePage, usePageTitle } from "../../shell/index";
import type { PageProps } from "../../shell/index";
import { Button, Chip, EmptyState, ErrorState, Field, Icon, IconButton, LoadingRows, Switch, ask, confirm, cx, openMenu, toast } from "../../ui/index";
import type { MenuItem } from "../../ui/index";
import { EVERY, ago, categoryName, changeFeed, checkFeeds, everyName, fail, feedMenu, moveFeed, openFeed, problemText, swatchOf, unfollow } from "./actions";
import { openVaultId, reloadLib, useLib, useSession } from "./data.ts";
import { openAddFeed } from "./overlays";
import { Locked } from "./parts";

type TabId = "feeds" | "categories" | "opml";
const TABS: readonly { id: TabId; label: string; icon: "feed" | "tag" | "up" }[] = [{ id: "feeds", label: "Feeds", icon: "feed" }, { id: "categories", label: "Categories", icon: "tag" }, { id: "opml", label: "Import and export", icon: "up" }];
const site = (feed: Feed) => feed.url.replace(/^https?:\/\//, "").replace(/\/$/, "");

function FeedRow({ feed, categories }: { feed: Feed; categories: Category[] }) {
  const moved = feed.problem?.kind === "moved" ? feed.problem.newUrl : null;
  const more = (button: HTMLElement) => openMenu(button, [...feedMenu(feed).filter((item) => !(typeof item === "object" && item !== null && "label" in item && item.label === "Unfollow")),
    { label: feed.enabled ? "Pause this feed" : "Check this feed again", icon: feed.enabled ? "minus" : "refresh", run: () => void changeFeed(feed, { enabled: !feed.enabled }, feed.enabled ? `${feed.title} is paused.` : `${feed.title} is checked again.`) },
    { label: "Change the address", icon: "link", run: () => void ask({ title: "Change the feed address", label: "Address", action: "Use this address", initial: feed.url,
      hint: "Your articles and what you have read stay as they are." }).then((url) => { if (url && url !== feed.url) void changeFeed(feed, { url }, "The feed uses the new address."); }) },
    { label: "Unfollow", icon: "trash", danger: true, run: () => void unfollow(feed) }], { right: true, label: feed.title });
  return <>
    <tr onContextMenu={(event) => { event.preventDefault(); openMenu({ x: event.clientX, y: event.clientY }, feedMenu(feed), { label: feed.title }); }}>
      <td className="t"><button type="button" className="fname" dir="auto" data-tip="Open its articles" onClick={() => openFeed(feed)}>{feed.title}</button> <span className="muted mono" dir="ltr">{site(feed)}</span></td>
      <td className="over"><button type="button" className={cx("chip", feed.categoryId ? "cat cat-" + swatchOf(feed.categoryId, categories) : "dash")} aria-haspopup="menu"
        aria-label={`Category: ${categoryName(feed.categoryId, categories)}. Change`} onClick={(event) => openMenu(event.currentTarget, [{ head: "Category" },
          ...categories.map((category): MenuItem => ({ label: category.name, swatch: swatchOf(category.id, categories), run: () => moveFeed(feed, category.id) })),
          "-", { label: "No category", swatch: "none", run: () => moveFeed(feed, null) }], { label: "Category" })}><span dir="auto">{feed.categoryId ? categoryName(feed.categoryId, categories) : "Choose"}</span></button></td>
      <td><button type="button" className="tool" aria-haspopup="menu" aria-label={`Check every ${everyName(feed.everyMinutes)}. Change`} onClick={(event) => openMenu(event.currentTarget, [{ head: "Check every" },
        ...EVERY.map(([minutes, label]): MenuItem => ({ label, checked: feed.everyMinutes === minutes, run: () => void changeFeed(feed, { everyMinutes: minutes }) }))], { label: "Check every" })}>
        {everyName(feed.everyMinutes)}<Icon name="chevD" size={12} /></button></td>
      <td><Switch label={`Suggest ${feed.title} first`} on={feed.suggestFirst} onChange={(on) => void changeFeed(feed, { suggestFirst: on })} /></td>
      <td>{feed.problem ? <Chip kind="warn" icon="warn">Needs a fix</Chip> : !feed.enabled ? <span className="muted">Paused</span>
        : <span className="muted">{feed.unread ? `${feed.unread.toLocaleString("en")} unread, ` : ""}{feed.lastCheckedAt ? "checked " + ago(feed.lastCheckedAt) : "not checked yet"}</span>}</td>
      <td className="c0 over"><IconButton icon="more" label={"More for " + feed.title} aria-haspopup="menu" onClick={(event) => more(event.currentTarget)} /></td>
    </tr>
    {feed.problem && <tr className="feedrow-fix"><td colSpan={6}><div className="fix" role="group" aria-label={`Fix ${feed.title}`}><Icon name="warn" />
      <div className="ft"><b>{problemText(feed)}</b>{moved ? <><span dir="auto">{feed.title}</span> now publishes at <span className="addr" dir="ltr">{moved.replace(/^https?:\/\//, "")}</span>. The old address answers with a redirect. </>
        : feed.problem.kind === "unreachable" ? "The site did not answer. It may be down for a while; the app tries again by itself. " : feed.problem.kind === "blocked" ? "The site answers, but refuses the app. "
          : feed.problem.kind === "gone" ? "The site says this feed was removed. " : "The address answers with a page that is not a feed. "}
        Your {feed.total.toLocaleString("en")} {feed.total === 1 ? "article" : "articles"} and what you have read stay as they are.
        {feed.retryAfter && feed.retryAfter > Date.now() / 1000 && " The site asked the app to wait before it tries again."}</div>
      <div className="row wrap">{moved && <Button size="sm" kind="primary" onClick={() => void changeFeed(feed, { url: moved }, `${feed.title} now uses the new address.`).then((ok) => { if (ok) void checkFeeds([feed.id]); })}>Use the new address</Button>}
        <Button size="sm" onClick={() => void checkFeeds([feed.id])}>Check again</Button><Button size="sm" kind="quiet" onClick={() => void unfollow(feed)}>Unfollow</Button></div></div></td></tr>}
  </>;
}

function FeedsTab({ feeds, categories }: { feeds: Feed[]; categories: Category[] }) {
  const [find, setFind] = useState("");
  const words = find.trim().toLowerCase().split(/\s+/).filter(Boolean);
  const shown = words.length ? feeds.filter((feed) => words.every((word) => (feed.title + " " + feed.url + " " + categoryName(feed.categoryId, categories)).toLowerCase().includes(word))) : feeds;
  if (!feeds.length) return <EmptyState icon="feed" title="You follow no feeds yet" actions={<Button kind="primary" icon="plus" onClick={() => openAddFeed()}>Follow a feed</Button>}>
    Paste the address of a site you like, or bring your feeds from another reader under "Import and export".</EmptyState>;
  return <div className="scroll">
    {feeds.length > 8 && <div className="mf-find"><Field icon="search" label="Find a feed in this list" placeholder="Find a feed" value={find} onChange={(event) => setFind(event.target.value)} /></div>}
    <table className="tbl"><thead><tr><th>Feed</th><th className="w15">Category</th><th className="w12">Check every</th><th className="w11">Suggest first</th><th>State</th><th className="c0"><span className="sr">More</span></th></tr></thead>
      <tbody>{shown.map((feed) => <FeedRow key={feed.id} feed={feed} categories={categories} />)}</tbody></table>
    <div className="more">{shown.length < feeds.length ? `${shown.length} of ${feeds.length} feeds match.` : `${feeds.length === 1 ? "1 feed" : feeds.length + " feeds"} in ${categories.length === 1 ? "1 category" : categories.length + " categories"}.`} Right-click a feed for more, or drag it onto a category in the sidebar.</div>
  </div>;
}

function CategoriesTab({ feeds, categories }: { feeds: Feed[]; categories: Category[] }) {
  const [fresh, setFresh] = useState("");
  const add = async () => {
    const vaultId = openVaultId(), name = fresh.trim();
    if (!vaultId || !name) return;
    try { await categoriesApi.categoryAdd({ vaultId, name }); setFresh(""); toast(<>Added the category <b dir="auto">{name}</b>.</>); } catch (reason) { fail(reason); }
  };
  const rename = async (category: Category, input: HTMLInputElement) => {
    const vaultId = openVaultId(), name = input.value.trim();
    if (!vaultId || !name || name === category.name) { input.value = category.name; return; }
    try { await categoriesApi.categoryRename({ vaultId, id: category.id, name }); } catch (reason) { input.value = category.name; fail(reason); }
  };
  const remove = async (category: Category) => {
    const vaultId = openVaultId();
    if (!vaultId) return;
    const own = feeds.filter((feed) => feed.categoryId === category.id).length, to = categories.find((other) => other.id !== category.id) ?? null;
    if (!await confirm({ title: `Delete the category ${category.name}?`, danger: true, action: "Delete category",
      body: own ? `Its ${own === 1 ? "feed moves" : own + " feeds move"} to ${to ? to.name : "no category"}. No feed, article or clip is deleted.` : "No feed, article or clip is deleted." })) return;
    try { await categoriesApi.categoryDelete({ vaultId, id: category.id, moveFeedsTo: to?.id ?? null }); toast(<>Deleted <b dir="auto">{category.name}</b>.{own && to ? ` ${own === 1 ? "1 feed" : own + " feeds"} moved to ${to.name}.` : ""}</>); }
    catch (reason) { toast(toCommandError(reason).code === "conflict" ? "Keep at least one category." : toCommandError(reason).message, { bad: true }); }
  };
  return <div className="scroll"><div className="page"><div className="panel narrow"><h3>Categories</h3><p>A category groups feeds in the sidebar and colours their pictures, board columns and canvas groups.</p>
    {categories.map((category) => <div className="listrow" key={category.id}><span className={"swatch cat-" + swatchOf(category.id, categories)} />
      <input className="input grow" defaultValue={category.name} key={category.name} dir="auto" aria-label={`Name of the category ${category.name}`} maxLength={80}
        onBlur={(event) => void rename(category, event.currentTarget)} onKeyDown={(event) => { if (event.key === "Enter") event.currentTarget.blur(); if (event.key === "Escape") { event.currentTarget.value = category.name; event.currentTarget.blur(); } }} />
      <span className="muted nowrap">{category.feeds === 1 ? "1 feed" : `${category.feeds} feeds`}</span><IconButton icon="trash" label={"Delete category " + category.name} onClick={() => void remove(category)} /></div>)}
    <form className="listrow" onSubmit={(event) => { event.preventDefault(); void add(); }}><span className="swatch" /><input className="input grow" placeholder="New category" aria-label="New category name" dir="auto" maxLength={80} value={fresh}
      onChange={(event) => setFresh(event.target.value)} /><Button size="sm" submit disabled={!fresh.trim()}>Add</Button></form></div></div></div>;
}

function OpmlTab({ feeds }: { feeds: Feed[] }) {
  const [file, setFile] = useState<{ path: string; preview: OpmlPreview } | null>(null), [busy, setBusy] = useState(false);
  const name = (path: string) => path.split(/[\\/]/).pop() ?? path;
  const choose = async () => {
    const vaultId = openVaultId();
    if (!vaultId) return;
    try {
      const { path } = await app.appPickFile({ title: "Choose an OPML file", extensions: ["opml", "xml"] });
      if (!path) return;
      setFile({ path, preview: await feedsApi.opmlPreview({ vaultId, path }) });
    } catch (reason) { fail(reason); }
  };
  const follow = async () => {
    const vaultId = openVaultId();
    if (!vaultId || !file) return;
    setBusy(true);
    try {
      const done = await feedsApi.opmlImport({ vaultId, path: file.path });
      setFile(null);
      toast(done.added ? `Following ${done.added === 1 ? "1 new feed" : done.added + " new feeds"} from the file.` : "Nothing new was in the file.");
    } catch (reason) { fail(reason); } finally { setBusy(false); }
  };
  const save = async () => {
    const vaultId = openVaultId();
    if (!vaultId) return;
    try {
      const { path } = await app.appPickFile({ title: "Save your feeds as OPML", extensions: ["opml"], save: true, suggestedName: "clipcatcher-feeds.opml" });
      if (!path) return;
      const done = await feedsApi.opmlExport({ vaultId, path });
      toast(<>Saved {done.feeds === 1 ? "1 feed" : `${done.feeds} feeds`} to <span className="mono" dir="ltr">{name(path)}</span>. That file is not encrypted.</>);
    } catch (reason) { fail(reason); }
  };
  const fresh = file?.preview.feeds.filter((item) => item.fresh) ?? [];
  return <div className="scroll"><div className="page"><div className="two">
    <div className="panel"><h3>Import</h3><p>Bring feeds from another reader. ClipCatcher reads an OPML file and asks before it follows anything.</p>
      {file ? <><div className="mf-note" role="status"><Icon name="check" /><div><b dir="ltr">{name(file.path)}</b><br />
        {file.preview.found === 1 ? "1 feed found." : `${file.preview.found} feeds found.`} {fresh.length ? <>{fresh.length === 1 ? "1 is new" : `${fresh.length} are new`}: {fresh.slice(0, 4).map((item, i) => <span key={item.url}>{i > 0 && ", "}<b dir="auto">{item.title ?? item.url}</b></span>)}{fresh.length > 4 && ` and ${fresh.length - 4} more`}.</> : "None is new."}
        {file.preview.found - file.preview.refused - fresh.length > 0 && ` ${file.preview.found - file.preview.refused - fresh.length} you already follow.`}
        {file.preview.refused > 0 && ` ${file.preview.refused} cannot be followed, because ${file.preview.refused === 1 ? "its address is" : "their addresses are"} not a web address.`}</div></div>
        <div className="row wrap"><Button kind="primary" disabled={!fresh.length || busy} onClick={() => void follow()}>{fresh.length === 1 ? "Follow the 1 new feed" : `Follow the ${fresh.length} new feeds`}</Button>
          <Button kind="quiet" onClick={() => void choose()}>Choose another file</Button><Button kind="quiet" onClick={() => setFile(null)}>Cancel</Button></div></>
        : <Button icon="up" onClick={() => void choose()}>Choose a file</Button>}</div>
    <div className="panel"><h3>Export</h3><p>Save your {feeds.length === 1 ? "1 feed" : `${feeds.length} feeds`} and their categories as one OPML file that any reader can open. The file is plain text: anyone who gets it can read which feeds you follow.</p>
      <Button icon="down" disabled={!feeds.length} onClick={() => void save()}>Export OPML</Button></div>
  </div></div></div>;
}

export function ManagePage({ params }: PageProps<{ tab: TabId }>) {
  const page = usePage(), session = useSession(), lib = useLib();
  usePageTitle("Manage feeds");
  const tab = TABS.some((item) => item.id === params.tab) ? params.tab : "feeds";
  useEffect(() => { if (tab !== params.tab) page.setParams({ tab }); }, [tab, params.tab, page]);
  if (!session) return <div className="content fd fd-manage"><LoadingRows label="Opening" /></div>;
  if (session.state !== "open") return <div className="content fd fd-manage"><Locked session={session} what="Your feeds" /></div>;
  const { feeds, categories } = lib;
  return <div className="content fd fd-manage">
    <Crumb><Icon name="feed" size={14} /><b>Manage feeds</b></Crumb>
    <PageActions><IconButton icon="refresh" label="Check all feeds now" disabled={lib.counts?.checking} onClick={() => void checkFeeds()} /></PageActions>
    <div className="base-h"><h1>Feeds</h1>
      <div className="vtabs" role="tablist" aria-label="Manage feeds" onKeyDown={(event) => {
        const by = event.key === "ArrowRight" ? 1 : event.key === "ArrowLeft" ? -1 : 0;
        if (!by) return;
        event.preventDefault();
        const next = TABS[(TABS.findIndex((item) => item.id === tab) + by + TABS.length) % TABS.length]!;
        page.setParams({ tab: next.id });
        (event.currentTarget.querySelector(`[data-tab="${next.id}"]`) as HTMLElement | null)?.focus();
      }}>{TABS.map((item) => <button key={item.id} type="button" className="vtab" role="tab" data-tab={item.id} aria-selected={tab === item.id} tabIndex={tab === item.id ? 0 : -1}
        onClick={() => page.setParams({ tab: item.id })}><Icon name={item.icon} size={14} />{item.label}</button>)}</div>
      <div className="mf-add"><Button kind="primary" icon="plus" onClick={() => openAddFeed()}>Follow a feed</Button></div></div>
    <div className="mf-body" role="tabpanel" aria-label={TABS.find((item) => item.id === tab)!.label}>
      {!feeds || !categories ? lib.error ? <ErrorState message={lib.error.message} detail={lib.error.code} onRetry={() => void reloadLib()} /> : <LoadingRows count={8} label="Reading your feeds" />
        : tab === "categories" ? <CategoriesTab feeds={feeds} categories={categories} /> : tab === "opml" ? <OpmlTab feeds={feeds} /> : <FeedsTab feeds={feeds} categories={categories} />}</div>
    {feeds && <StatusItem>{feeds.length === 1 ? "1 feed" : `${feeds.length} feeds`}</StatusItem>}
  </div>;
}

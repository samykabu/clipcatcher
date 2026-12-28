import { onReset, sessionMap } from "../../api/session.ts";
// The list of articles behind the reader: it loads page by page, also when the list is grouped (group
// after group, so nothing moves once it is on screen), and it can refresh what is shown without losing the
// place. An article opened under "Unread" stays where it is until the reader changes the filter.
import type { ArticleCard, ArticleGroup, ArticleGroupBy, ArticlePage, ArticleQuery, ArticleScope, CommandError, ReadStatus } from "../../api/index.ts";

export interface ListQuery { scope: ArticleScope; status: ReadStatus; sort: "new" | "old"; search: string; group: ArticleGroupBy }
export interface ListApi {
  page(query: ArticleQuery, cursor: string | null, limit: number): Promise<ArticlePage>;
  groups(query: ArticleQuery, by: ArticleGroupBy): Promise<ArticleGroup[]>;
}
export interface Group { key: string; name: string; total: number }
export interface Row { card: ArticleCard; group: string }
interface Loaded { rows: Row[]; groups: Group[]; total: number; counts: ArticlePage["counts"] | null; at: number; cursor: string | null; done: boolean }

export const STEP = 30;
const fresh = (): Loaded => ({ rows: [], groups: [], total: 0, counts: null, at: 0, cursor: null, done: false });
const baseQuery = (q: ListQuery): ArticleQuery => ({ scope: q.scope, status: q.status, sort: q.sort, ...(q.search.trim() ? { search: q.search.trim() } : {}) });
export const queryKey = (vaultId: string, q: ListQuery) => JSON.stringify([vaultId, q.scope, q.status, q.sort, q.search.trim(), q.group]);

export class ArticleList {
  rows: Row[] = [];
  groups: Group[] = [];
  total = 0;
  counts: ArticlePage["counts"] | null = null;
  done = false;
  /** The first page is in, or it failed. */ ready = false;
  busy = false;
  error: CommandError | null = null;
  /** Ids that stay in the list although they no longer fit the filter. */ readonly keep = new Set<string>();
  private state = fresh();
  private round = 0;
  private running: Promise<void> | null = null;
  private listeners = new Set<() => void>();
  readonly query: ListQuery;
  private readonly api: ListApi;
  private readonly asError: (reason: unknown) => CommandError;

  constructor(query: ListQuery, api: ListApi, asError: (reason: unknown) => CommandError) { this.query = query; this.api = api; this.asError = asError; }

  subscribe = (fn: () => void) => { this.listeners.add(fn); return () => { this.listeners.delete(fn); }; };
  private tell() { this.version += 1; this.listeners.forEach((fn) => fn()); }
  version = 0;
  getVersion = () => this.version;

  /** Loads until `want` more rows are in, or the end. */
  private async fill(into: Loaded, want: number): Promise<void> {
    const q = this.query, grouped = q.group !== "none";
    if (grouped && !into.groups.length && !into.done) {
      const [groups, head] = await Promise.all([this.api.groups(baseQuery(q), q.group), this.api.page(baseQuery(q), null, 1)]);
      into.groups = groups.map((group) => ({ key: group.key, name: group.name, total: group.articles }));
      into.total = into.groups.reduce((sum, group) => sum + group.total, 0);
      into.counts = head.counts;
      if (!into.groups.length) { into.done = true; return; }
    }
    let got = 0;
    while (got < want && !into.done) {
      const group = grouped ? into.groups[into.at] : undefined;
      if (grouped && !group) { into.done = true; break; }
      const page = await this.api.page(group ? { ...baseQuery(q), group: { by: q.group, key: group.key } } : baseQuery(q), into.cursor, Math.min(200, Math.max(1, want - got)));
      for (const card of page.items) into.rows.push({ card, group: group?.key ?? "" });
      got += page.items.length;
      if (!grouped) { into.total = page.total; into.counts = page.counts; }
      into.cursor = page.nextCursor;
      if (page.nextCursor === null) { if (grouped && into.at < into.groups.length - 1) into.at += 1; else into.done = true; }
      else if (!page.items.length) { into.done = true; }
    }
  }
  private show(next: Loaded) {
    this.state = next;
    const have = new Set(next.rows.map((row) => row.card.id));
    // Rows that were kept on purpose stay where they were, marked as they are now.
    const kept = this.rows.filter((row) => this.keep.has(row.card.id) && !have.has(row.card.id));
    let rows = next.rows;
    if (kept.length) {
      rows = [...next.rows];
      const order = this.rows.map((row) => row.card.id);
      for (const row of kept) {
        const mine = order.indexOf(row.card.id);
        let at = -1;
        for (let i = mine - 1; i >= 0 && at < 0; i--) { const j = rows.findIndex((other) => other.card.id === order[i]); if (j >= 0 && rows[j]!.group === row.group) at = j + 1; }
        for (let i = mine + 1; i < order.length && at < 0; i++) { const j = rows.findIndex((other) => other.card.id === order[i]); if (j >= 0 && rows[j]!.group === row.group) at = j; }
        if (at < 0 && !rows.length) at = 0;
        if (at >= 0) rows.splice(at, 0, row);
      }
    }
    const extra = rows.length - next.rows.length;
    this.rows = rows;
    this.groups = next.groups.map((group) => ({ ...group, total: group.total + rows.filter((row) => row.group === group.key && !have.has(row.card.id)).length }));
    if (extra && this.query.group !== "none") for (const row of rows) if (!this.groups.some((group) => group.key === row.group)) this.groups.push({ key: row.group, name: row.group, total: 1 });
    this.total = next.total + extra;
    this.counts = next.counts;
    this.done = next.done;
  }
  private run(work: (mine: number) => Promise<void>): Promise<void> {
    if (this.running) return this.running;
    const mine = this.round;
    this.busy = true;
    this.tell();
    const job: Promise<void> = work(mine).catch((reason: unknown) => { if (mine === this.round) this.error = this.asError(reason); })
      .finally(() => { if (this.running === job) { this.running = null; this.busy = false; this.ready = true; this.tell(); } });
    this.running = job;
    return job;
  }
  /** The next step of the list. */
  more(): Promise<void> {
    if (this.done && this.ready) return Promise.resolve();
    return this.run(async (mine) => {
      this.error = null;
      const next: Loaded = { ...this.state, rows: [...this.state.rows] };
      try { await this.fill(next, STEP); }
      catch (reason) {
        if (this.asError(reason).code !== "stale_cursor") throw reason;
        // The list changed too much for the cursor: read what is shown again, then go on.
        const again = fresh();
        await this.fill(again, this.state.rows.length + STEP);
        if (mine === this.round) this.show(again);
        return;
      }
      if (mine === this.round) this.show(next);
    });
  }
  /** Reads again what is shown. Order and kept rows stay; the place on screen does not move. */
  async refresh(): Promise<void> {
    if (this.running) await this.running.catch(() => {});
    this.round += 1;
    const want = Math.max(STEP, this.state.rows.length);
    return this.run(async (mine) => {
      const next = fresh();
      await this.fill(next, want);
      if (mine === this.round) { this.error = null; this.show(next); }
    });
  }
  /** Changes one article where it stands, at once, before the hub confirms. */
  patch(id: string, change: Partial<ArticleCard>, stay = false) {
    const at = this.rows.findIndex((row) => row.card.id === id);
    if (at < 0) return;
    if (stay) this.keep.add(id);
    this.rows = this.rows.map((row, i) => i === at ? { ...row, card: { ...row.card, ...change } } : row);
    this.state = { ...this.state, rows: this.state.rows.map((row) => row.card.id === id ? { ...row, card: { ...row.card, ...change } } : row) };
    this.tell();
  }
  patchAll(change: (card: ArticleCard) => Partial<ArticleCard> | null) {
    const apply = (row: Row) => { const patch = change(row.card); return patch ? { ...row, card: { ...row.card, ...patch } } : row; };
    this.rows = this.rows.map(apply);
    this.state = { ...this.state, rows: this.state.rows.map(apply) };
    this.tell();
  }
  indexOf(id: string) { return this.rows.findIndex((row) => row.card.id === id); }
}

/* ---------- lists that are kept while their tab is behind, so coming back finds the same rows ---------- */
// Articles are never part of a protected folder: when one locks, the lists stay as long as they were and
// read themselves again under the new session.
const cache = sessionMap<string, ArticleList>(() => true);
onReset((gone) => { if (gone) for (const list of cache.values()) void list.refresh(); });
export function listFor(key: string, make: () => ArticleList): ArticleList {
  let list = cache.get(key);
  if (list) { cache.delete(key); cache.set(key, list); return list; }
  list = make();
  cache.set(key, list);
  while (cache.size > 8) cache.delete(cache.keys().next().value as string);
  return list;
}
export function forgetLists() { cache.clear(); }
export const openLists = () => [...cache.values()];

/** What the article in the side page needs from the list it was opened from, by tab. */
export interface PeekList { next(id: string): ArticleCard | null; go(id: string): void }
export const peekLists = sessionMap<string, PeekList>();

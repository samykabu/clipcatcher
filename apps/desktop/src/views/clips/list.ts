import { sessionMap } from "../../api/session.ts";
// A list of clips that grows by pages. It starts again when the question changes, and reads itself
// again, to the same length, when clips change elsewhere, so the reader keeps the place.
import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { clips, errorText, toCommandError } from "../../api/index";
import type { ClipCard, ClipCounts, ClipQuery, CommandError } from "../../api/index";
import { mergeKept } from "./merge.ts";
import { refreshSession, useVault, useVersion } from "./vault";

export const STEP = 30;
const MOST = 200;
// How far each list was loaded, so a list that is shown again (after a tab switch, or coming back from a
// clip) is as long as it was and the reader finds the old place. Numbers only, no content.
const lengths = sessionMap<string, number>((key, _length, gone) => !gone.names(key));
function remember(key: string, length: number) {
  lengths.delete(key);
  lengths.set(key, length);
  if (lengths.size > 60) lengths.delete(lengths.keys().next().value!);
}

export interface ClipList {
  items: ClipCard[]; total: number; counts: ClipCounts | null;
  /** The first page has not arrived yet. */ loading: boolean;
  /** A further page is on its way. */ busy: boolean;
  error: CommandError | null; /** Loading more failed; the list stays. */ moreProblem: string | null;
  more: () => Promise<void>; reload: () => void;
  /** Show a change at once, before the hub has answered. */ patch: (ids: string[], change: Partial<ClipCard>) => void;
  /** Keep these in the list although they no longer fit the filter, so a clip does not vanish while it is read. */ keep: (ids: string[]) => void;
  /** Stop keeping these (they were moved or deleted). With `gone`, they also leave the list at once. */ forget: (ids: string[], gone?: boolean) => void;
}

interface State { key: string; items: ClipCard[]; total: number; counts: ClipCounts | null; cursor: string | null; loading: boolean; busy: boolean; error: CommandError | null; moreProblem: string | null }
const empty = (key: string, loading: boolean): State => ({ key, items: [], total: 0, counts: null, cursor: null, loading, busy: false, error: null, moreProblem: null });

export { mergeKept } from "./merge.ts";

export function useClipList(query: ClipQuery | null, step = STEP): ClipList {
  const { vaultId } = useVault();
  const version = useVersion("clips", "folders", "categories");
  const key = vaultId && query ? vaultId + "\n" + JSON.stringify(query) : "";
  const [state, setState] = useState<State>(() => empty(key, !!key));
  const [again, setAgain] = useState(0);
  const run = useRef(0);
  const now = useRef(state);
  now.current = state;
  const kept = useRef(new Set<string>());
  const asked = useRef(query);
  asked.current = query;

  useEffect(() => {
    const mine = ++run.current;
    if (!key || !vaultId) { kept.current = new Set(); setState(empty("", false)); return; }
    // "The same list again" only once it has been read; a list just mounted starts from what is remembered.
    const same = now.current.key === key && !now.current.loading;
    if (!same) { kept.current = new Set(); setState(empty(key, true)); }
    // Read as much as was shown, so a change elsewhere does not shorten the list under the reader.
    const want = same ? Math.max(step, now.current.items.length) : Math.max(step, Math.min(2000, lengths.get(key) ?? 0));
    void (async () => {
      try {
        let items: ClipCard[] = [], cursor: string | null = null, total = 0, counts: ClipCounts | null = null;
        do {
          const page = await clips.clipsPage({ vaultId, query: asked.current!, cursor, limit: Math.min(MOST, want - items.length) });
          if (mine !== run.current) return;
          items = [...items, ...page.items]; cursor = page.nextCursor; total = page.total; counts = page.counts;
        } while (cursor && items.length < want);
        // Only "unread" can lose a clip by reading it; nothing else is held back.
        const merged = same && asked.current?.status === "unread" ? mergeKept(now.current.items, items, kept.current) : items;
        setState({ key, items: merged, total: total + (merged.length - items.length), counts, cursor, loading: false, busy: false, error: null, moreProblem: null });
      } catch (reason) {
        if (mine !== run.current) return;
        const error = toCommandError(reason);
        if (error.code === "vault_locked" || error.code === "vault_changed") { void refreshSession(); setState(empty(key, false)); return; }
        setState((prior) => ({ ...prior, key, loading: false, busy: false, error }));
      }
    })();
  }, [key, vaultId, version, again, step]);

  const more = useCallback(async () => {
    const at = now.current;
    if (!vaultId || !at.key || at.busy || at.loading || !at.cursor) return;
    const mine = run.current;
    setState((prior) => ({ ...prior, busy: true, moreProblem: null }));
    try {
      const page = await clips.clipsPage({ vaultId, query: asked.current!, cursor: at.cursor, limit: step });
      if (mine !== run.current) return;
      setState((prior) => { const have = new Set(prior.items.map((item) => item.id));
        return { ...prior, items: [...prior.items, ...page.items.filter((item) => !have.has(item.id))], cursor: page.nextCursor, counts: page.counts, busy: false }; });
    } catch (reason) {
      if (mine !== run.current) return;
      const error = toCommandError(reason);
      if (error.code === "stale_cursor") { setAgain((n) => n + 1); return; }
      if (error.code === "vault_locked" || error.code === "vault_changed") { void refreshSession(); return; }
      setState((prior) => ({ ...prior, busy: false, moreProblem: errorText(error) }));
    }
  }, [vaultId, step]);
  const reload = useCallback(() => setAgain((n) => n + 1), []);
  const patch = useCallback((ids: string[], change: Partial<ClipCard>) =>
    setState((prior) => ({ ...prior, items: prior.items.map((item) => ids.includes(item.id) ? { ...item, ...change } : item) })), []);
  const keep = useCallback((ids: string[]) => { ids.forEach((id) => kept.current.add(id)); }, []);
  const forget = useCallback((ids: string[], gone = false) => {
    ids.forEach((id) => kept.current.delete(id));
    if (gone) setState((prior) => { const items = prior.items.filter((item) => !ids.includes(item.id)); return { ...prior, items, total: Math.max(items.length, prior.total - (prior.items.length - items.length)) }; });
  }, []);

  useEffect(() => { if (state.key && !state.loading && !state.error) remember(state.key, state.items.length); }, [state]);
  const fits = state.key === key;
  return useMemo(() => fits ? { items: state.items, total: Math.max(state.total, state.items.length), counts: state.counts, loading: state.loading, busy: state.busy, error: state.error,
    moreProblem: state.moreProblem, more, reload, patch, keep, forget }
    : { items: [], total: 0, counts: null, loading: !!key, busy: false, error: null, moreProblem: null, more, reload, patch, keep, forget }, [fits, state, key, more, reload, patch, keep, forget]);
}

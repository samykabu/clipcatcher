// Time for the mock. Every timer goes through a Clock, so a test can step time by hand.

export interface Clock {
  /** Milliseconds since 1970. */
  now(): number;
  setTimeout(run: () => void, ms: number): number;
  clearTimeout(id: number): void;
}

/** The mock's "today": 24 December 2026, 10:00 UTC. Sample dates are counted back from here. */
export const MOCK_EPOCH_MS = Date.UTC(2026, 11, 24, 10, 0, 0);

/** Real timers. Time starts at the mock's "today" and runs at normal speed. Timers never keep Node alive. */
export function realClock(): Clock {
  const started = Date.now();
  const handles = new Map<number, ReturnType<typeof setTimeout>>();
  let next = 1;
  return {
    now: () => MOCK_EPOCH_MS + (Date.now() - started),
    setTimeout(run, ms) {
      const id = next++;
      const handle = setTimeout(() => {
        handles.delete(id);
        run();
      }, ms);
      (handle as { unref?: () => void }).unref?.();
      handles.set(id, handle);
      return id;
    },
    clearTimeout(id) {
      const handle = handles.get(id);
      if (handle !== undefined) clearTimeout(handle);
      handles.delete(id);
    },
  };
}

export interface ManualClock extends Clock {
  /** Move time on and run every timer that falls due, in order. */
  tick(ms: number): void;
  /** Like `tick`, but lets waiting promises run between timers. Use this in tests. */
  advance(ms: number): Promise<void>;
  /** Timers that are waiting. */
  pending(): number;
}

/** A clock that only moves when told to. Nothing here touches a real timer. */
export function manualClock(startMs = MOCK_EPOCH_MS): ManualClock {
  let now = startMs;
  let next = 1;
  const timers = new Map<number, { at: number; run: () => void }>();
  const due = (until: number): number | null => {
    let best: number | null = null;
    for (const [id, t] of timers) {
      if (t.at > until) continue;
      const b = best === null ? undefined : timers.get(best);
      if (!b || t.at < b.at || (t.at === b.at && id < (best as number))) best = id;
    }
    return best;
  };
  const runOne = (until: number): boolean => {
    const id = due(until);
    if (id === null) return false;
    const t = timers.get(id) as { at: number; run: () => void };
    timers.delete(id);
    now = Math.max(now, t.at);
    t.run();
    return true;
  };
  const settle = async (): Promise<void> => {
    for (let i = 0; i < 12; i++) await Promise.resolve();
  };
  return {
    now: () => now,
    setTimeout(run, ms) {
      const id = next++;
      timers.set(id, { at: now + Math.max(0, ms), run });
      return id;
    },
    clearTimeout(id) {
      timers.delete(id);
    },
    tick(ms) {
      const until = now + ms;
      while (runOne(until)) { /* keep going */ }
      now = until;
    },
    async advance(ms) {
      const until = now + ms;
      await settle();
      while (runOne(until)) await settle();
      now = until;
      await settle();
    },
    pending: () => timers.size,
  };
}

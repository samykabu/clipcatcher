// The one place the Cutting mat window talks to the hub.
// Every command goes out as invoke(name, { request: input }) and comes back as
// its typed answer, or as a CommandError the views can show as it is.
import { acceptAnswer, acceptSession, getSession, onReset, sessionEpoch, subscribeSession } from "./session.ts";
import type { Session } from "./contract/vaults";
import { invoke } from "@tauri-apps/api/core";
import { COMMANDS } from "./contract/commands.ts";
import type { CommandName, In, Out } from "./contract/commands";
import type { CommandError, ErrorCode, Page } from "./contract/common";
import type { EventMap, EventName } from "./contract/events";

// A record, so the compiler complains when a code is added to the contract and not here.
const CODES: Record<ErrorCode, true> = {
  invalid_input: true, not_found: true, already_exists: true, conflict: true, vault_locked: true,
  vault_changed: true, vault_unavailable: true, vault_read_only: true, vault_busy: true, wrong_secret: true,
  weak_passphrase: true, not_allowed: true, plugin_failed: true, catalog_unavailable: true, offline: true,
  timeout: true, cancelled: true, stale_cursor: true, stale: true, name_too_long: true, unsupported: true,
  storage_failure: true, update_rejected: true, internal: true, folder_locked: true, folder_damaged: true, contract_error: true,
};

const FALLBACK_TEXT = "Something went wrong. Try again.";

function record(value: unknown): value is Record<string, unknown> {
  return value !== null && typeof value === "object" && !Array.isArray(value);
}

function wellFormed(value: unknown): value is Record<string, unknown> & { code: string; message: string } {
  return record(value) && typeof value.code === "string" && typeof value.message === "string" && value.message !== "";
}

/** True for an error object of the contract: a known code and a message. */
export function isCommandError(value: unknown): value is CommandError {
  return wellFormed(value) && Object.prototype.hasOwnProperty.call(CODES, value.code);
}

/** The text to show for anything a command threw. */
export function errorText(error: unknown): string {
  return wellFormed(error) ? error.message : FALLBACK_TEXT;
}

/** Turns whatever a command rejected with into a CommandError. */
export function toCommandError(reason: unknown): CommandError {
  if (isCommandError(reason)) return reason;
  if (!wellFormed(reason)) {
    return { code: "contract_error", message: "The app gave an answer the window did not understand." };
  }
  const error: CommandError = { code: "internal", message: reason.message };
  if (record(reason.detail)) error.detail = reason.detail as unknown as CommandError["detail"];
  return error;
}

/**
 * Runs one command of the contract. Resolves with its answer, or rejects with a CommandError.
 * A command that works in a vault is not sent without a `vaultId`.
 */
export async function call<K extends CommandName>(name: K, input: In<K>): Promise<Out<K>> {
  const scope = COMMANDS[name]?.scope;
  if (scope === "vault" || scope === "named") {
    const given: unknown = input;
    const vaultId = record(given) ? given.vaultId : undefined;
    if (typeof vaultId !== "string" || vaultId === "") {
      throw { code: "invalid_input", message: "No vault was named for this action." } satisfies CommandError;
    }
  }
  let epoch = sessionEpoch();
  const scoped = scope === "vault" || (scope === "either" && "vaultId" in input && !!input.vaultId);
  let off: (() => void) | undefined;
  try {
    const session = getSession();
    const request = invoke<Out<K>>(name, { request: scoped && session ? { ...input, generation: session.generation } : input });
    if (!scoped) return await request;
    // A folder lock can publish its new session before replying. Wait for the hub to confirm it.
    let lockSession: Session | undefined;
    const cancelled = new Promise<never>((_, reject) => {
      off = onReset(() => {
        const next = getSession();
        if (name === "folder_lock" && !lockSession && session?.state === "open" && next?.state === "open"
          && "vaultId" in input && session.vault?.id === input.vaultId && next.vault?.id === input.vaultId
          && next.generation > session.generation) {
          lockSession = next;
          epoch = sessionEpoch();
        } else reject(expired);
      });
    });
    const result = await Promise.race([request, cancelled]);
    if (epoch !== sessionEpoch()) throw expired;
    if (lockSession) {
      const reply = result as Session;
      if (reply.state !== "open" || reply.vault?.id !== lockSession.vault?.id || reply.generation !== lockSession.generation) throw expired;
    }
    return result;
  } catch (reason) {
    if (scoped && epoch !== sessionEpoch()) throw expired;
    throw toCommandError(reason);
  } finally { off?.(); }
}

export const expired: CommandError = { code: "vault_changed", message: "The vault changed." };

let watching = false;
/** One hub subscription for the window, including independent roots. Subscribe before reading. */
export function startSession() {
  if (watching) return;
  watching = true;
  void listenRaw("session-changed", acceptSession).then(() => {
    void call("session_get", {}).then(acceptAnswer, () => { /* The gate shows the startup error. */ });
  }, () => { watching = false; });
}

/** Listens to one event of the contract. Resolves with the function that stops listening. */
export async function listen<E extends EventName>(
  name: E, handler: (payload: EventMap[E]) => void,
): Promise<() => void> {
  if (watching && name === "session-changed") return subscribeSession(s => (handler as (s: Session) => void)(s));
  return listenRaw(name, handler);
}

async function listenRaw<E extends EventName>(name: E, handler: (payload: EventMap[E]) => void) {
  const event = await import("@tauri-apps/api/event");
  return event.listen<EventMap[E]>(name, ({ payload }) => handler(payload));
}

/** A list that grows one page at a time, for "load more". */
export interface Pager<T> {
  /** Everything loaded so far. A new array after each change. */
  items: T[];
  /** How many items the whole list has. 0 before the first page. */
  total: number;
  /** true when the last page is in. */
  done: boolean;
  /** Loads the next page. Does nothing when done. Calls made while one runs share it. */
  more(): Promise<void>;
  /** Back to an empty list; the next `more` loads the first page. */
  reset(): void;
}

/**
 * Wraps a paged command. `load` gets the cursor of the page wanted, null for the first.
 * When the hub answers `stale_cursor`, the list starts again from the first page, once.
 */
export function pages<T>(load: (cursor: string | null) => Promise<Page<T>>): Pager<T> {
  let cursor: string | null = null;
  let round = 0;
  let running: Promise<void> | null = null;

  async function next(): Promise<void> {
    const mine = round;
    const from = cursor;
    let page: Page<T>;
    let restarted = false;
    try {
      page = await load(from);
    } catch (error) {
      if (from === null || !isCommandError(error) || error.code !== "stale_cursor") throw error;
      if (mine !== round) return;
      page = await load(null);
      restarted = true;
    }
    if (mine !== round) return;
    pager.items = restarted ? [...page.items] : [...pager.items, ...page.items];
    pager.total = page.total;
    cursor = page.nextCursor;
    pager.done = page.nextCursor === null;
  }

  const pager: Pager<T> = {
    items: [],
    total: 0,
    done: false,
    more() {
      if (pager.done) return Promise.resolve();
      if (!running) {
        const mine: Promise<void> = next().finally(() => { if (running === mine) running = null; });
        running = mine;
      }
      return running;
    },
    reset() {
      round += 1;
      running = null;
      cursor = null;
      pager.items = [];
      pager.total = 0;
      pager.done = false;
    },
  };
  return pager;
}

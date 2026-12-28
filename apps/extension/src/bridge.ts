/**
 * Typed native-messaging bridge client (F08 transport layer).
 *
 * Speaks the envelope protocol from packages/contracts/schemas/bridge/v1:
 *   {protocolVersion: 1, type, payload}
 * Chrome delivers framing (4-byte LE length + UTF-8 JSON) for us through
 * chrome.runtime.sendNativeMessage / connectNative.
 *
 * Error taxonomy (distinct, per F08 acceptance):
 *   host_missing       — Chrome could not find/launch com.clipperfeed.host
 *   hub_unavailable    — host answered; hub pipe was not running
 *   timeout            — no reply within BRIDGE_TIMEOUT_MS
 *   invalid_response   — host replied with something that is not a valid envelope
 *   version_mismatch   — peer envelope carried a different protocolVersion major
 *
 * Issue 10 r4: send, parseReply and checkReplyShape enforce the EXPECTED
 * reply type, the COMPLETE per-type schema, and EXACT ID correlation
 * INCLUDING error envelopes. A missing, null or different id in a reply to a
 * correlated request can NEVER resolve it as a host error: an error envelope
 * that does not correlate exactly is invalid_response. The round-3 client
 * exempted error envelopes from correlation; that exemption is gone.
 */

import type {
  BridgeError,
  BridgeErrorCode as ContractBridgeErrorCode,
  BridgeMessage,
  BridgeMessageMap,
  BridgePayloads,
  BridgeProtocolVersion,
  ClipResultPayload,
  FeedResultPayload,
  HubStatusPayload,
  RequestId,
} from "@clipperfeed/contracts";
import { MAX_BRIDGE_MESSAGE_BYTES, MAX_MARKDOWN_BYTES, MAX_DESTINATION_BYTES, MAX_FOLDERS, MAX_LOOKUP_FEEDS } from "./contracts-runtime.js";

export const HOST_NAME = "com.clipperfeed.host";
export const BRIDGE_PROTOCOL_VERSION = 1 as BridgeProtocolVersion;
export const BRIDGE_TIMEOUT_MS = 5_000;
/** The host itself waits five seconds for the app. This leaves time for its answer to arrive. */
export const OPEN_TIMEOUT_MS = 7_000;
/** The host's words when nobody serves the app's pipe (crates/native-host/src/protocol.rs). */
const NOT_RUNNING = "hub is not running";

/**
 * Issue 12: UTF-8 byte budget for ONE serialized envelope frame, consistent
 * with the host's inbound cap (framing.rs DEFAULT_MAX_MESSAGE_BYTES =
 * MAX_BRIDGE_MESSAGE_BYTES = 2 MiB) and INCLUDING JSON overhead — the check
 * runs on the EXACT bytes that go on the wire (JSON.stringify of the
 * envelope), so there is no separate overhead estimate to drift.
 */
export const MAX_OUTGOING_FRAME_BYTES = MAX_BRIDGE_MESSAGE_BYTES;

/** Issue 12: UTF-8 byte length of a string (NOT code units — emoji/CJK
 *  reach the byte limit at roughly a third of the code-unit count). */
export function utf8ByteLength(s: string): number {
  return new TextEncoder().encode(s).length;
}

/** Issue 11: destination path bound (clip-save targetFolder / list entries), UTF-8 bytes. */
const DESTINATION_MAX_LEN = MAX_DESTINATION_BYTES;

/**
 * Distinct failure kinds the popup must render differently (F08). Issue 10:
 * every Chrome transport failure and every host-reported code maps to its own
 * kind — registration failures, disconnects, invalid input, and version
 * mismatches are never lumped together as "bridge_error" or "host_missing".
 */
export type BridgeErrorCode =
  /** Chrome could not find or launch com.clipperfeed.host (not registered). */
  | "host_missing"
  /** The native host connection dropped mid-exchange (Chrome killed/crashed it). */
  | "host_disconnected"
  /** Sending the message threw for a non-registration reason. */
  | "host_transport"
  /** The host answered with a hub_unavailable error. */
  | "hub_unavailable"
  /** The host answered with a vault_unavailable error. */
  | "vault_unavailable"
  /** The host answered with an invalid_request error. */
  | "invalid_request"
  /** No reply within the timeout. */
  | "timeout"
  /** The host replied with something that is not a valid envelope. */
  | "invalid_response"
  /** Peer envelope carried a different protocolVersion major. */
  | "version_mismatch"
  /** Any other host-reported bridge error code. */
  | "bridge_error";

/** Maps a host bridgeError code (error.json) to its distinct outcome. */
const HOST_CODE_OUTCOME: Record<string, BridgeErrorCode> = {
  invalid_request: "invalid_request",
  version_mismatch: "version_mismatch",
  hub_unavailable: "hub_unavailable",
  vault_unavailable: "vault_unavailable",
};

/** A vault as the app lists it. The id is stable; the path never leaves the app. */
export interface VaultInfo {
  id: string;
  name: string;
  encrypted: boolean;
  encryption?: "none" | "partial" | "full";
  encryptedPercent?: number;
  locked: boolean;
  /** The vault the app window shows now. */
  open: boolean;
  /** False when the app cannot reach the vault's folder. */
  available: boolean;
  /** Clips that wait in this vault to be filed. */
  waiting: number;
}
export const MAX_VAULTS = 64;
/** What a newer app says it can do, in hub.status. An older app says nothing. */
export type HubFeature = "vaults" | "waiting" | "feedCount" | "pageMetadata" | "protectedFolders";
const HUB_FEATURES: readonly string[] = ["vaults", "waiting", "feedCount", "pageMetadata", "protectedFolders"];
/** hub.status of a newer app. `vaultPath` is still sent; it is used only to name the vault of an older app. */
export interface HubVaultStatus { vaultId?: string; vaultName?: string; locked?: boolean; features?: HubFeature[] }
/** A feed as the Feeds tab lists it. No address is sent. */
export interface FeedRow { subscriptionId: string; title: string; category?: string; unread: number; moved?: boolean }
export interface FeedCount { vaultId: string; locked: boolean; feeds?: number; unread?: number; failing?: number; items?: FeedRow[] }
const MAX_FEED_ITEMS = 200;
const VAULT_ID = /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/;
const isVaultId = (value: unknown): value is string => typeof value === "string" && VAULT_ID.test(value);
/** Codes a vault-aware app may answer with. */
export const VAULT_ERROR_CODES = ["vault_changed", "vault_locked", "vault_unknown"] as const;

export class BridgeErrorClass extends Error {
  constructor(
    public readonly kind: BridgeErrorCode,
    message: string,
    /** The bridge error code when the host replied with an error envelope. */
    public readonly bridgeCode?: string,
    /** The requestId the host correlated with, when the error envelope carried one. */
    public readonly requestId?: string,
  ) {
    super(message);
    this.name = "BridgeError";
  }
}

export interface SendOptions {
  /** Milliseconds before the request is aborted with `timeout`. */
  timeoutMs?: number;
}

/**
 * Issue 12: the recognized host bridgeError codes (error.json enum). An
 * error envelope carrying anything else is NOT a recognized error — it
 * becomes invalid_response instead of an ordinary host error (review: "a
 * mismatched error became an ordinary host error").
 */
const RECOGNIZED_ERROR_CODES: ReadonlySet<string> = new Set<ContractBridgeErrorCode | typeof VAULT_ERROR_CODES[number]>([
  "invalid_request",
  "version_mismatch",
  "hub_unavailable",
  "vault_unavailable",
  "vault_read_only",
  "feed_invalid",
  "feed_unreachable",
  "unsupported_content",
  "duplicate_request",
  "internal",
  ...VAULT_ERROR_CODES,
  "folder_not_ready",
]);

/** Minimal chrome surface the bridge needs; injectable so tests can mock it. */
export interface NativeMessagingApi {
  send(
    appName: string,
    message: object,
    callback: (response: unknown) => void,
  ): void;
}

const defaultChromeApi: NativeMessagingApi = {
  send: (appName, message, callback) =>
    chrome.runtime.sendNativeMessage(appName, message, callback),
};

let nextRequestCounter = 0;

/**
 * Opaque request id: unique per sender, echoed in the matching result.
 * Issue 11: operations (clip.save, feed.subscribe, status queries) use
 * crypto.randomUUID so the id is opaque and stable across retries of the
 * same operation; the counter fallback keeps tests and non-secure contexts
 * working without exposing timestamps as identity.
 */
export function newRequestId(): RequestId {
  if (typeof crypto !== "undefined" && typeof crypto.randomUUID === "function") {
    return crypto.randomUUID();
  }
  nextRequestCounter += 1;
  return `ext-${Date.now().toString(36)}-${nextRequestCounter}`;
}

/**
 * Sends one envelope and awaits the single reply. sendNativeMessage gives us
 * exactly one response callback per message, so correlation is implicit;
 * requestId is still carried in the payload for hub-side dedupe/retry (F08).
 *
 * R is the envelope type of the expected reply; it defaults to the request
 * type but callers usually differ (status -> hub.status, clip.save ->
 * clip.result). The host may also answer any request with an `error`
 * envelope, which parseReply turns into a BridgeErrorClass — but ONLY when
 * the error correlates exactly with the sent id (issue 10 r4).
 */
export async function send<T extends keyof BridgePayloads, R extends keyof BridgePayloads = T>(
  type: T,
  payload: BridgePayloads[T],
  options: SendOptions & { api?: NativeMessagingApi; expectedReplyType?: string } = {},
): Promise<BridgeMessage<R>> {
  // Runtime name of the expected reply type. R is a type parameter and not
  // usable as a value, so the wrappers pin it via options.expectedReplyType;
  // when absent, the reply type is NOT pinned (parseReply then accepts any
  // known reply type — the correlation check still applies).
  const expectedReplyType = options.expectedReplyType;
  const api = options.api ?? defaultChromeApi;
  const timeoutMs = options.timeoutMs ?? BRIDGE_TIMEOUT_MS;

  // The mapped-union envelope cannot be checked against a generic T directly
  // (TS widens type/payload to the full unions and the pair stops matching any
  // member). Construct the concrete member via BridgeMessageMap[T], which is
  // exactly the member the conditional resolves to for this T — no weakening:
  // the payload/type pair is still checked against the member's own shape.
  const envelope = {
    protocolVersion: BRIDGE_PROTOCOL_VERSION,
    type,
    payload,
  } as BridgeMessageMap[T];

  // Issue 12: enforce BOTH byte budgets BEFORE dispatch, measured on the
  // exact wire bytes (JSON.stringify), not code units:
  //  (a) clip.save markdown: MAX_MARKDOWN_BYTES (1 MiB) of UTF-8 bytes;
  //  (b) the serialized frame: MAX_OUTGOING_FRAME_BYTES (2 MiB, the host's
  //      inbound cap) INCLUDING JSON overhead.
  // Oversized inputs throw BEFORE any native call (zero dispatches).
  const serialized = JSON.stringify(envelope);
  const frameBytes = utf8ByteLength(serialized);
  if (frameBytes > MAX_OUTGOING_FRAME_BYTES) {
    throw new BridgeErrorClass(
      "invalid_request",
      `serialized envelope of ${frameBytes} UTF-8 bytes exceeds the ${MAX_OUTGOING_FRAME_BYTES}-byte frame budget`,
    );
  }
  if (type === "clip.save") {
    const md = (payload as { markdown?: unknown }).markdown;
    if (typeof md === "string") {
      const mdBytes = utf8ByteLength(md);
      if (mdBytes > MAX_MARKDOWN_BYTES) {
        throw new BridgeErrorClass(
          "invalid_request",
          `clip.save markdown of ${mdBytes} UTF-8 bytes exceeds the ${MAX_MARKDOWN_BYTES}-byte budget`,
        );
      }
    }
    const targetFolder = (payload as { targetFolder?: unknown }).targetFolder;
    if (targetFolder !== undefined && (typeof targetFolder !== "string" || !isValidDestinationPath(targetFolder))) {
      throw new BridgeErrorClass("invalid_request", "clip.save targetFolder must be a valid clips-relative destination");
    }
  }

  const raw = await new Promise<unknown>((resolve, reject) => {
    let settled = false;
    const timer = setTimeout(() => {
      if (!settled) {
        settled = true;
        reject(new BridgeErrorClass("timeout", `no reply within ${timeoutMs} ms`));
      }
    }, timeoutMs);

    try {
      // Chrome serializes the message object itself; pass the parsed wire
      // bytes back as an object so both peers agree on what was measured.
      api.send(HOST_NAME, JSON.parse(serialized) as BridgeMessageMap[T], (response) => {
        if (settled) return;
        settled = true;
        clearTimeout(timer);
        // Chrome surfaces launch failures (host not registered) as a
        // lastError on the callback with an undefined/empty response; a
        // connection that drops mid-exchange also lands here but with a
        // different message. Issue 10: distinguish the two.
        const lastError = chrome.runtime.lastError;
        if (lastError) {
          const message = lastError.message ?? "native host error";
          if (/not found|specified native messaging host not found/i.test(message)) {
            reject(new BridgeErrorClass("host_missing", message));
          } else if (/disappear|terminate|gone|exited/i.test(message)) {
            reject(new BridgeErrorClass("host_disconnected", message));
          } else {
            // Every other Chrome transport failure (access denied, port
            // closed, launch error) is a transport outcome of its own.
            reject(new BridgeErrorClass("host_transport", message));
          }
        } else {
          resolve(response);
        }
      });
    } catch (e) {
      if (!settled) {
        settled = true;
        clearTimeout(timer);
        // A synchronous throw from sendNativeMessage is a transport-level
        // failure (issue 10), not automatically "host missing".
        reject(new BridgeErrorClass("host_transport", String(e)));
      }
    }
  });

  // Issue 10 r4: pass the requestId the caller SENT so parseReply can
  // enforce correlation — INCLUDING for error envelopes — and the expected
  // reply type so a wrong-type reply is rejected.
  const sentId = (payload as { requestId?: unknown }).requestId;
  return parseReply<R>(raw, typeof sentId === "string" ? sentId : undefined, expectedReplyType);
}

/**
 * Validates and unwraps a raw host reply into a typed envelope.
 * Exported for tests. Never throws anything but BridgeErrorClass.
 *
 * Issue 10 r4 STRICTNESS (the review's accepted-bad table): the compiled
 * client must REJECT, not coerce —
 *  - reply `type` must be the expected reply type (or a valid `error`
 *    envelope); a wrong type is invalid_response;
 *  - `payload.requestId` must EQUAL the requestId the caller sent
 *    (correlation) for EVERY reply type INCLUDING `error`: a missing, null
 *    or different id can never resolve a correlated request as a host error
 *    (round-3 exemption removed);
 *  - the payload shape must match the reply schema's COMPLETE per-type
 *    required fields (checkReplyShape below);
 *  - error envelopes must carry a RECOGNIZED code (error.json enum); an
 *    unrecognized code is invalid_response, not an ordinary host error.
 * `expectedRequestId` is optional so unsolicited/legacy callers can still
 * parse; the send path always passes it.
 */
export function parseReply<T extends keyof BridgePayloads>(
  raw: unknown,
  expectedRequestId?: string,
  /** The expected reply type name at runtime (the send path passes `R`). */
  expectedType?: string,
): BridgeMessage<T> {
  if (typeof raw !== "object" || raw === null) {
    throw new BridgeErrorClass("invalid_response", "reply is not an object");
  }
  const env = raw as Record<string, unknown>;
  if (env.protocolVersion !== BRIDGE_PROTOCOL_VERSION) {
    throw new BridgeErrorClass(
      "version_mismatch",
      `host speaks protocol v${String(env.protocolVersion)}, expected v${BRIDGE_PROTOCOL_VERSION}`,
    );
  }
  const type = env.type;
  if (typeof type !== "string") {
    throw new BridgeErrorClass("invalid_response", "reply missing type");
  }
  const payload = env.payload;
  if (typeof payload !== "object" || payload === null) {
    throw new BridgeErrorClass("invalid_response", `reply ${type} missing payload object`);
  }
  const p = payload as Record<string, unknown>;

  // Issue 10 r4: the reply type must be the EXPECTED reply type (or `error`
  // when an expected type was pinned). Checked BEFORE correlation so a
  // wrong-type envelope cannot slip through as "any known".
  if (!isKnownReplyType(type) || (expectedType !== undefined && type !== expectedType && type !== "error")) {
    throw new BridgeErrorClass(
      "invalid_response",
      `reply type ${type} does not match expected reply type ${expectedType ?? "(any known)"}`,
    );
  }

  // Issue 10 r4: EXACT correlation INCLUDING error envelopes. When the
  // caller passed the id it sent, EVERY reply — including an `error`
  // envelope — must echo exactly that id. Missing, null or different ids
  // are invalid_response, never a resolved host error (the round-3 client
  // exempted errors; that let a mismatched error resolve as hub_unavailable).
  if (expectedRequestId !== undefined) {
    const rid = p.requestId;
    if (typeof rid !== "string" || rid !== expectedRequestId) {
      throw new BridgeErrorClass(
        "invalid_response",
        `reply requestId ${JSON.stringify(rid ?? null)} does not correlate with sent ${expectedRequestId}`,
      );
    }
  }

  // Issue 10 r3/r4: per-type COMPLETE payload shape checks (required fields,
  // mutual exclusion, extra keys) before any type-specific handling.
  checkReplyShape(type, p);

  // Issue 10: an error envelope maps its host-reported code to a DISTINCT
  // outcome. Issue 10 r3: the code must be RECOGNIZED (error.json enum);
  // anything else is invalid_response rather than an ordinary host error.
  if (type === "error") {
    const err = p.error as BridgeError | undefined;
    const code = err?.code;
    if (typeof code !== "string" || !RECOGNIZED_ERROR_CODES.has(code)) {
      throw new BridgeErrorClass(
        "invalid_response",
        `error envelope carries unrecognized code ${JSON.stringify(code ?? null)}`,
      );
    }
    const kind: BridgeErrorCode = HOST_CODE_OUTCOME[code] ?? "bridge_error";
    throw new BridgeErrorClass(
      kind,
      typeof err?.message === "string" ? err.message : "host error",
      code,
      typeof p.requestId === "string" ? p.requestId : undefined,
    );
  }

  return raw as BridgeMessage<T>;
}

/** Reply types the extension accepts from the host (request types are never
 *  answers except via `error`). */
const REPLY_TYPES: ReadonlySet<string> = new Set([
  "hub.status",
  "listDestinations.result",
  "operationStatus.result",
  "clip.result",
  "feed.result",
  "listFolders.result",
  "page.lookup.result",
  "clip.undo.result",
  "app.open.result",
  "vault.list.result",
  "feed.count.result",
  "error",
]);

function isKnownReplyType(type: string): boolean {
  return REPLY_TYPES.has(type);
}

/** Issue 10 r4: id validity measured in Unicode CODE POINTS (not UTF-16
 *  units — a 128-emoji id is 128 code points but 256 UTF-16 units; the
 *  round-3 client rejected it with its UTF-16 length check). */
function isIdCodePoints(v: unknown): v is string {
  if (typeof v !== "string") return false;
  const n = Array.from(v).length;
  return n > 0 && n <= 128;
}

/** Issue 10 r3/r4: COMPLETE per-reply-type shape checks mirroring the v1
 *  schemas: required fields, additionalProperties:false (extra keys),
 *  mutually exclusive success/failure, and the operationStatus done/pending
 *  discrimination with the nested result's required `type`. */
function checkReplyShape(type: string, p: Record<string, unknown>): void {
  const hasOnly = (allowed: string[]): void => {
    for (const k of Object.keys(p)) {
      if (!allowed.includes(k)) {
        throw new BridgeErrorClass("invalid_response", `reply ${type} has unexpected key '${k}'`);
      }
    }
  };
  const require = (ok: boolean): void => {
    if (!ok) throw new BridgeErrorClass("invalid_response", `reply ${type} does not match its contract`);
  };
  switch (type) {
    case "hub.status": {
      hasOnly(["connected", "requestId", "version", "vaultPath", "vaultId", "vaultName", "locked", "features"]);
      // What a newer app adds. Only a connected app may say it.
      const added = ["vaultId", "vaultName", "locked", "features"].filter((key) => key in p);
      require(p.connected === true || added.length === 0);
      require((p.vaultId === undefined || isVaultId(p.vaultId)) && (p.vaultName === undefined || isText(p.vaultName, 120)) &&
        (p.locked === undefined || typeof p.locked === "boolean") &&
        (p.features === undefined || (isListOf(p.features, 16, (name) => HUB_FEATURES.includes(name as string)) &&
          new Set(p.features as string[]).size === (p.features as string[]).length)));
      if (typeof p.connected !== "boolean") {
        throw new BridgeErrorClass("invalid_response", "hub.status payload requires connected boolean");
      }
      if (p.connected === true) {
        if (typeof p.version !== "string" || p.version.length === 0) {
          throw new BridgeErrorClass("invalid_response", "connected hub.status requires version");
        }
        if (typeof p.vaultPath !== "string" || p.vaultPath.length === 0) {
          throw new BridgeErrorClass("invalid_response", "connected hub.status requires vaultPath");
        }
      } else {
        // Round-3 regression: "disconnected status carrying vault data" was
        // accepted. connected:false MUST NOT carry version/vaultPath.
        if ("version" in p || "vaultPath" in p) {
          throw new BridgeErrorClass(
            "invalid_response",
            "disconnected hub.status must not carry version/vaultPath",
          );
        }
      }
      if (p.requestId !== undefined && !isIdCodePoints(p.requestId)) {
        throw new BridgeErrorClass("invalid_response", "hub.status requestId must be 1..128 chars");
      }
      return;
    }
    case "listDestinations.result": {
      hasOnly(["requestId", "destinations"]);
      if (!isIdCodePoints(p.requestId)) {
        throw new BridgeErrorClass("invalid_response", "listDestinations.result requires requestId");
      }
      if (!Array.isArray(p.destinations) || p.destinations.length > 256 ||
          p.destinations.some((d) => typeof d !== "string" && !(hasKeys(d, ["path", "protected"]) && d.protected === true && typeof d.path === "string"))) {
        throw new BridgeErrorClass("invalid_response", "listDestinations.result requires destinations string array");
      }
      // Issue 11: ONE clips-relative rule — reject traversal, absolute
      // paths, drive prefixes, blank components and backslashes.
      for (const entry of p.destinations) {
        const d = typeof entry === "string" ? entry : entry.path;
        if (!isValidDestinationPath(d)) {
          throw new BridgeErrorClass(
            "invalid_response",
            `listDestinations.result contains a non-clips-relative path ${JSON.stringify(d)}`,
          );
        }
      }
      return;
    }
    case "operationStatus.result": {
      hasOnly(["requestId", "opId", "state", "result"]);
      if (!isIdCodePoints(p.requestId)) {
        throw new BridgeErrorClass("invalid_response", "operationStatus.result requires requestId");
      }
      if (!isIdCodePoints(p.opId)) {
        throw new BridgeErrorClass("invalid_response", "operationStatus.result requires opId");
      }
      if (p.state !== "pending" && p.state !== "done" && p.state !== "unknown") {
        throw new BridgeErrorClass("invalid_response", "operationStatus.result state must be pending|done|unknown");
      }
      if (p.state === "done") {
        if (typeof p.result !== "object" || p.result === null || Array.isArray(p.result)) {
          throw new BridgeErrorClass("invalid_response", "operationStatus.result done requires inline result");
        }
        checkNestedResult(p.result as Record<string, unknown>);
      } else if ("result" in p) {
        // Round-3 regression: "pending with a result" was accepted.
        throw new BridgeErrorClass("invalid_response", `operationStatus.result ${p.state} must not carry result`);
      }
      return;
    }
    case "clip.result": {
      hasOnly(["type", "requestId", "ok", "filePath", "itemId", "error", "waitingIn", "waiting", "vaultId"]);
      require(p.vaultId === undefined || isVaultId(p.vaultId));
      if (p.type !== undefined && p.type !== "clip.result") {
        throw new BridgeErrorClass("invalid_response", "clip.result type discriminator must be clip.result");
      }
      if (!isIdCodePoints(p.requestId)) {
        throw new BridgeErrorClass("invalid_response", "clip.result requires requestId");
      }
      checkResultCore(p, "clip.result");
      return;
    }
    case "feed.result": {
      hasOnly(["type", "requestId", "ok", "subscriptionId", "alreadySubscribed", "error", "waiting", "vaultId"]);
      require(p.vaultId === undefined || isVaultId(p.vaultId));
      if (p.type !== undefined && p.type !== "feed.result") {
        throw new BridgeErrorClass("invalid_response", "feed.result type discriminator must be feed.result");
      }
      if (!isIdCodePoints(p.requestId)) {
        throw new BridgeErrorClass("invalid_response", "feed.result requires requestId");
      }
      checkResultCore(p, "feed.result");
      return;
    }
    case "listFolders.result": {
      hasOnly(["requestId", "folders", "clips", "truncated", "vaultId", "locked"]);
      // A locked vault may name its folders. It never says how much is in them.
      require((p.vaultId === undefined || isVaultId(p.vaultId)) && (p.locked === undefined ||
        (p.locked === true && p.clips === 0 && isListOf(p.folders, MAX_FOLDERS, (folder) => hasKeys(folder, ["path", "clips", "protected"]) && (folder.protected === true || folder.clips === 0)))));
      require(isIdCodePoints(p.requestId) && isCount(p.clips) && typeof p.truncated === "boolean" &&
        isListOf(p.folders, MAX_FOLDERS, (folder) => hasKeys(folder, ["path", "clips", "protected"]) &&
          typeof folder.path === "string" && isValidDestinationPath(folder.path) && (folder.protected === true ? !("clips" in folder) : !("protected" in folder) && isCount(folder.clips))));
      return;
    }
    case "page.lookup.result": {
      hasOnly(["requestId", "clip", "clipCount", "complete", "following", "categories", "suggestedCategory", "vaultId", "locked"]);
      // A locked vault tells nothing about the page.
      require((p.vaultId === undefined || isVaultId(p.vaultId)) && (p.locked === undefined || (p.locked === true && p.clip === undefined &&
        p.clipCount === 0 && p.suggestedCategory === undefined && isListOf(p.following, 0, () => false) && isListOf(p.categories, 0, () => false))));
      const clipOk = p.clip === undefined ? p.clipCount === 0
        : isCount(p.clipCount) && p.clipCount > 0 && hasKeys(p.clip, ["itemId", "title", "filePath"]) &&
          isText(p.clip.itemId, 512) && isText(p.clip.title, 512) && isText(p.clip.filePath, 1024);
      require(isIdCodePoints(p.requestId) && clipOk && typeof p.complete === "boolean" &&
        (p.suggestedCategory === undefined || isText(p.suggestedCategory, 256)) &&
        isListOf(p.categories, 256, (name) => isText(name, 256)) &&
        isListOf(p.following, MAX_LOOKUP_FEEDS, (feed) => hasKeys(feed, ["feedUrl", "category"]) &&
          typeof feed.feedUrl === "string" && /^https?:\/\//.test(feed.feedUrl) &&
          (feed.category === undefined || isText(feed.category, 256))));
      return;
    }
    case "clip.undo.result": {
      hasOnly(["requestId", "opId", "state"]);
      require(isIdCodePoints(p.requestId) && isIdCodePoints(p.opId) &&
        ["removed", "changed", "missing", "expired", "unknown"].includes(p.state as string));
      return;
    }
    case "app.open.result": {
      hasOnly(["requestId", "state"]);
      require(isIdCodePoints(p.requestId) && (p.state === "shown" || p.state === "starting"));
      return;
    }
    case "vault.list.result": {
      hasOnly(["requestId", "vaults", "openVaultId"]);
      require(isIdCodePoints(p.requestId) && (p.openVaultId === undefined || isVaultId(p.openVaultId)) && isListOf(p.vaults, MAX_VAULTS, (vault) =>
        hasKeys(vault, ["vaultId", "name", "open", "encrypted", "locked", "available", "waiting", "encryption", "encryptedPercent"]) &&
        validEncryption(vault) && isVaultId(vault.vaultId) && isText(vault.name, 120) &&
        typeof vault.encrypted === "boolean" && typeof vault.locked === "boolean" && typeof vault.open === "boolean" &&
        typeof vault.available === "boolean" && isCount(vault.waiting) && (vault.encrypted || !vault.locked)));
      // The schema cannot say these two, so they are checked here: no id twice, and one open vault at most.
      const listed = p.vaults as { vaultId: string; open: boolean }[];
      require(new Set(listed.map(({ vaultId }) => vaultId)).size === listed.length && listed.filter(({ open }) => open).length <= 1 &&
        listed.every(({ vaultId, open }) => open === (vaultId === p.openVaultId)));
      return;
    }
    case "feed.count.result": {
      hasOnly(["requestId", "vaultId", "locked", "feeds", "unread", "failing", "items"]);
      const numbers = ["feeds", "unread", "failing", "items"].filter((key) => key in p);
      require(isIdCodePoints(p.requestId) && isVaultId(p.vaultId) && typeof p.locked === "boolean" &&
        (p.locked ? numbers.length === 0 : isCount(p.feeds) && isCount(p.unread)) && (p.failing === undefined || isCount(p.failing)) &&
        (p.items === undefined || isListOf(p.items, MAX_FEED_ITEMS, (item) => hasKeys(item, ["subscriptionId", "title", "category", "unread", "moved"]) &&
          isText(item.subscriptionId, 512) && isText(item.title, 256) && (item.category === undefined || isText(item.category, 256)) &&
          isCount(item.unread) && (item.moved === undefined || item.moved === true))));
      return;
    }
    case "error": {
      // error.json: requestId string|null 1..128, error {code,message}.
      hasOnly(["requestId", "error"]);
      const rid = p.requestId;
      if (rid !== null && !isIdCodePoints(rid)) {
        throw new BridgeErrorClass("invalid_response", "error requestId must be a string or null");
      }
      const err = p.error;
      if (typeof err !== "object" || err === null) {
        throw new BridgeErrorClass("invalid_response", "error envelope requires error object");
      }
      const e = err as Record<string, unknown>;
      // A vault error may name the vault the app has open.
      const extraKeys = Object.keys(e).filter((k) => k !== "code" && k !== "message" && !(k === "vaultId" && isVaultId(e.vaultId)));
      if (extraKeys.length > 0) {
        throw new BridgeErrorClass("invalid_response", `error object has unexpected key '${extraKeys[0]}'`);
      }
      if (typeof e.code !== "string") {
        throw new BridgeErrorClass("invalid_response", "error requires code");
      }
      if (typeof e.message !== "string" || e.message.length === 0 || e.message.length > 1024) {
        throw new BridgeErrorClass("invalid_response", "error message must be 1..1024 chars");
      }
      return;
    }
    default:
      // Unreachable: isKnownReplyType gated the switch.
      throw new BridgeErrorClass("invalid_response", `reply type ${type} has no shape check`);
  }
}

function isText(value: unknown, max: number): value is string {
  return typeof value === "string" && value.length > 0 && Array.from(value).length <= max;
}

function isCount(value: unknown): value is number {
  return Number.isSafeInteger(value) && Number(value) >= 0;
}

function isListOf(value: unknown, max: number, check: (item: unknown) => boolean): boolean {
  return Array.isArray(value) && value.length <= max && value.every(check);
}

function validEncryption(vault: Record<string, unknown>): boolean {
  const { encryption, encryptedPercent, encrypted } = vault;
  if (encryption === "partial") {
    return encryptedPercent === undefined || (typeof encryptedPercent === "number" && isCount(encryptedPercent) && encryptedPercent <= 100);
  }
  return encryptedPercent === undefined && (encryption === undefined || encryption === (encrypted ? "full" : "none"));
}

function hasKeys(value: unknown, allowed: string[]): value is Record<string, unknown> {
  return typeof value === "object" && value !== null && !Array.isArray(value) &&
    Object.keys(value).every((key) => allowed.includes(key));
}

/** Shared success/failure core for clip.result and feed.result (standalone
 *  AND nested): ok boolean required; success carries the result ids and NO
 *  error; failure carries error {code,message} and NO result ids. */
function checkResultCore(p: Record<string, unknown>, type: string): void {
  const where = type === "clip.result" ? "clip.result" : "feed.result";
  if (typeof p.ok !== "boolean") {
    throw new BridgeErrorClass("invalid_response", `${where} requires ok boolean`);
  }
  if (p.waitingIn !== undefined && (type !== "clip.result" || p.waitingIn !== "folder" || p.waiting !== true)) {
    throw new BridgeErrorClass("invalid_response", "Invalid waiting folder");
  }
  if (p.waiting !== undefined && (p.waiting !== true || p.ok !== true)) {
    throw new BridgeErrorClass("invalid_response", `${where} waiting must be true on a success`);
  }
  // A vault that is locked or not open keeps the item and files it later. The ids are then those of the waiting item.
  if (p.waiting === true && "alreadySubscribed" in p) {
    throw new BridgeErrorClass("invalid_response", `${where} waiting must not carry alreadySubscribed`);
  }
  if (p.ok === true) {
    if (type === "clip.result") {
      if (typeof p.filePath !== "string" || p.filePath.length === 0 ||
          typeof p.itemId !== "string" || p.itemId.length === 0) {
        throw new BridgeErrorClass("invalid_response", "clip.result success requires filePath and itemId");
      }
    } else {
      if (typeof p.subscriptionId !== "string" || p.subscriptionId.length === 0) {
        throw new BridgeErrorClass("invalid_response", "feed.result success requires subscriptionId");
      }
    }
    // Round-3 regression: "success plus error" was accepted.
    if ("error" in p) {
      throw new BridgeErrorClass("invalid_response", `${where} success must not carry error`);
    }
  } else {
    const err = p.error as BridgeError | undefined;
    if (typeof err?.code !== "string" || typeof err?.message !== "string") {
      throw new BridgeErrorClass("invalid_response", `${where} failure requires error {code,message}`);
    }
    if (type === "clip.result" && ("filePath" in p || "itemId" in p)) {
      throw new BridgeErrorClass("invalid_response", "clip.result failure must not carry filePath/itemId");
    }
    if (type === "feed.result" && ("subscriptionId" in p || "alreadySubscribed" in p)) {
      throw new BridgeErrorClass("invalid_response", "feed.result failure must not carry subscriptionId/alreadySubscribed");
    }
  }
}

/** Issue 11 r4: the nested done result of an operationStatus reply must
 *  carry the envelope discriminator `type` (clip.result|feed.result) and a
 *  well-formed payload of that type (its requestId equals the opId — checked
 *  independently by the worker, never substituted with the query id). */
function checkNestedResult(r: Record<string, unknown>): void {
  if (r.type === "clip.result") {
    if (!isIdCodePoints(r.requestId)) {
      throw new BridgeErrorClass("invalid_response", "nested clip.result requires requestId");
    }
    checkResultCore(r, "clip.result");
    return;
  }
  if (r.type === "feed.result") {
    if (!isIdCodePoints(r.requestId)) {
      throw new BridgeErrorClass("invalid_response", "nested feed.result requires requestId");
    }
    checkResultCore(r, "feed.result");
    return;
  }
  throw new BridgeErrorClass(
    "invalid_response",
    `nested operationStatus result carries type ${JSON.stringify(r.type ?? null)}; expected clip.result|feed.result`,
  );
}

/** Issue 11 (round-19): ONE clips-relative destination rule (shared by the
 *  bridge's reply validation; mirrored by the listDestinations-result and
 *  clip-save schemas, the host gate and the TypeScript contract). Rejects
 *  traversal (../a), absolute paths, drive prefixes (C:/x), blank or
 *  whitespace-only components, backslashes, control characters and dot
 *  segments — including on the TRIMMED form of each segment (round-17 D2:
 *  "AI/ .drafts", "AI/   /notes" and "AI/notes. " are hidden/blank once
 *  trimmed). A leading "clips" segment in any case is rejected: paths are
 *  clips-relative WITHOUT the prefix, so it would double-prefix on disk —
 *  D2 compares the TRIMMED first segment against "clips" ignoring ASCII case
 *  (" clips/AI", " CLiPS" and " clips " are rejected; "AI/clips" and
 *  "Reading List/AI" are accepted). D3: the 1..256 UTF-8 byte bound is
 *  measured on the COMPLETE supplied string BEFORE any trim/normalization/
 *  splitting. "Reading List" is accepted; "AI" maps ONCE to clips/AI (the
 *  hub maps clips-relative to disk; the bridge never exposes the clips/
 *  prefix).
 *
 *  Round-19 whitespace rule (review #11): a segment may not START or END
 *  with a whitespace char — "whitespace" is the EXPLICIT set below, agreed
 *  byte-for-byte between JS and Rust. JS \s and Rust char::is_whitespace()
 *  disagree on exactly two chars (verified empirically over U+0000..U+FFFF
 *  with node + rustc): U+0085 NEL is \s in JS but NOT White_Space in Rust
 *  (Unicode 4.1 property), and U+FEFF BOM is White_Space in Rust but NOT \s
 *  in JS. So every consumer uses this literal set:
 *    U+0009-U+000D, U+0020, U+0085, U+00A0, U+1680, U+2000-U+200A,
 *    U+2028, U+2029, U+202F, U+205F, U+3000, U+FEFF
 *  (26 code points = JS trim's set, which equals Rust is_whitespace ∪
 *  {U+FEFF}; U+200B ZWSP is in NEITHER and stays allowed). This closes the
 *  review-18 G2 table: NEL and BOM endpoints are rejected everywhere.
 *  The interior checks still use runtime trim, whose whitespace sets
 *  (JS: above minus U+0085; Rust: above minus U+FEFF) are supersets of the
 *  endpoint set — so a segment that passes the endpoint rule can never have
 *  an interior char the other runtime's trim would miss. */
export function isValidDestinationPath(d: string): boolean {
  if (typeof d !== "string" || d.length === 0 || utf8ByteLength(d) > DESTINATION_MAX_LEN) return false;
  if (d.includes("\\") || d.includes(":")) return false; // drive prefixes, backslashes
  for (const ch of d) {
    const cp = ch.codePointAt(0)!;
    if (cp < 0x20 || cp === 0x7f) return false; // control characters
  }
  const segments = d.split("/");
  for (let i = 0; i < segments.length; i++) {
    const seg = segments[i]!;
    if (seg.length === 0) return false; // blank component (incl. leading/trailing //)
    // Endpoint rule (round-19 shared rule): a segment's first and last char
    // must be a boundary char — not / \ :, not a control, and not one of the
    // 26 shared whitespace code points. Interior dots and spaces are fine
    // ("x.y", "My List"); a segment may not start or end with a dot, a blank
    // or whitespace (" .drafts", "AI/notes. ", " clips ", NEL/BOM endpoints).
    const first = seg[0]!, last = seg[seg.length - 1]!;
    if (!isBoundaryChar(first) || !isBoundaryChar(last)) return false;
    const trimmed = seg.trim();
    if (trimmed.length === 0) return false; // whitespace-only component
    if (trimmed.startsWith(".") || trimmed.endsWith(".")) return false; // hidden/odd segments on the TRIMMED form
    // D2: the TRIMMED first segment equals "clips" ignoring ASCII case.
    if (i === 0 && trimmed.toLowerCase() === "clips") return false;
  }
  return true;
}

/** True when `ch` may be a segment's first/last char: not / \ :, not a C0
 *  control or DEL, and not one of the 26 round-19 shared whitespace code
 *  points (see isValidDestinationPath for the empirical JS/Rust agreement
 *  notes). Dots are allowed here (interior dots are fine); the
 *  trimmed-dot rule above rejects dot-adjacent segments. */
function isBoundaryChar(ch: string): boolean {
  if (SHARED_WS_CODE_POINTS.has(ch.codePointAt(0)!)) return false;
  if ("/\\: \t".includes(ch)) return false;
  const cp = ch.codePointAt(0)!;
  return cp > 0x1f && cp !== 0x7f;
}

/** The 26 whitespace code points shared by every consumer (round-19):
 *  U+0009-U+000D, U+0020, U+0085, U+00A0, U+1680, U+2000-U+200A, U+2028,
 *  U+2029, U+202F, U+205F, U+3000, U+FEFF (26 code points). */
const SHARED_WS_CODE_POINTS = new Set<number>([
  0x09, 0x0a, 0x0b, 0x0c, 0x0d, 0x20, 0x85, 0xa0, 0x1680,
  0x2000, 0x2001, 0x2002, 0x2003, 0x2004, 0x2005, 0x2006, 0x2007, 0x2008,
  0x2009, 0x200a, 0x2028, 0x2029, 0x202f, 0x205f, 0x3000, 0xfeff,
]);

// ---------------------------------------------------------------------------
// Convenience wrappers used by background/popup
// ---------------------------------------------------------------------------

export function requestStatus(options?: SendOptions): Promise<BridgeMessage<"hub.status">> {
  return send<"status", "hub.status">(
    "status",
    // The optional client is omitted so a new host can opt in to vault status.
    { requestId: "meta-folders-" + newRequestId() },
    { ...options, expectedReplyType: "hub.status" },
  );
}

export function sendClipSave(
  payload: Omit<BridgePayloads["clip.save"], "requestId"> & { requestId?: RequestId },
  options?: SendOptions,
): Promise<BridgeMessage<"clip.result">> {
  return send<"clip.save", "clip.result">(
    "clip.save",
    { requestId: newRequestId(), ...payload },
    { ...options, expectedReplyType: "clip.result" },
  );
}

export function sendFeedSubscribe(
  payload: Omit<BridgePayloads["feed.subscribe"], "requestId"> & { requestId?: RequestId },
  options?: SendOptions,
): Promise<BridgeMessage<"feed.result">> {
  return send<"feed.subscribe", "feed.result">(
    "feed.subscribe",
    { requestId: newRequestId(), ...payload },
    { ...options, expectedReplyType: "feed.result" },
  );
}

/** Issue 11: ask the hub for the destination folders shown in the popup. */
export function listDestinations(
  options?: SendOptions & { protectedFolders?: boolean },
): Promise<BridgeMessage<"listDestinations.result">> {
  return send<"listDestinations", "listDestinations.result">(
    "listDestinations",
    { requestId: newRequestId(), ...folderOption(options) },
    { ...options, expectedReplyType: "listDestinations.result" },
  );
}

/**
 * Issue 11: re-fetch the outcome of a previously sent operation. `opId` is
 * the opaque id the operation was sent with (its requestId); callers reuse
 * the same opId across retries.
 */
function folderOption(options?: { protectedFolders?: boolean }): { protectedFolders?: true } {
  return options?.protectedFolders ? { protectedFolders: true } : {};
}

export function operationStatus(
  opId: RequestId,
  options?: SendOptions & { vaultId?: string; protectedFolders?: boolean },
): Promise<BridgeMessage<"operationStatus.result">> {
  return send<"operationStatus", "operationStatus.result">(
    "operationStatus",
    { requestId: newRequestId(), opId, ...folderOption(options), ...withVault(options?.vaultId) },
    { ...options, expectedReplyType: "operationStatus.result" },
  );
}

/** Only a vault-aware app is told which vault a request is for. */
function withVault(vaultId: string | undefined): object {
  return vaultId === undefined ? {} : { vaultId };
}

/** The whole folder tree with counts. Older hubs answer invalid_request. */
export function listFolders(options?: SendOptions & { vaultId?: string; protectedFolders?: boolean }): Promise<BridgeMessage<"listFolders.result">> {
  return send<"listFolders", "listFolders.result">(
    "listFolders",
    { requestId: newRequestId(), ...folderOption(options), ...withVault(options?.vaultId) },
    { ...options, expectedReplyType: "listFolders.result" },
  );
}

/** What the hub already knows about a page. Sends its address and title, never its text. */
export function lookupPage(
  payload: Omit<BridgePayloads["page.lookup"], "requestId">,
  options?: SendOptions,
): Promise<BridgeMessage<"page.lookup.result">> {
  return send<"page.lookup", "page.lookup.result">(
    "page.lookup",
    { requestId: newRequestId(), ...payload },
    { ...options, expectedReplyType: "page.lookup.result" },
  );
}

/** Take back the clip that one recent clip.save created. */
export function undoClip(opId: RequestId, options?: SendOptions & { vaultId?: string }): Promise<BridgeMessage<"clip.undo.result">> {
  return send<"clip.undo", "clip.undo.result">(
    "clip.undo",
    { requestId: newRequestId(), opId, ...withVault(options?.vaultId) },
    { ...options, expectedReplyType: "clip.undo.result" },
  );
}

/** No app to talk to, and the host could not start one. */
export function isNotRunning(error: unknown): boolean {
  return error instanceof BridgeErrorClass && error.kind === "hub_unavailable" && error.message === NOT_RUNNING;
}

/** The answer was lost or late, so the same question may work a moment later. */
export function isTransient(error: unknown): boolean {
  return error instanceof BridgeErrorClass && !isNotRunning(error) &&
    ["host_disconnected", "host_transport", "hub_unavailable", "timeout"].includes(error.kind);
}

/** Show the desktop app, starting it when it is not running. */
export function openApp(
  target: { view?: "feeds" } | { view: "clip"; itemId: string },
  options?: SendOptions & { vaultId?: string },
): Promise<BridgeMessage<"app.open.result">> {
  return send<"app.open", "app.open.result">(
    "app.open",
    { requestId: newRequestId(), ...target, ...withVault(options?.vaultId) } as BridgePayloads["app.open"],
    { timeoutMs: OPEN_TIMEOUT_MS, ...options, expectedReplyType: "app.open.result" },
  );
}

/**
 * Vault messages, as packages/contracts/BRIDGE-VAULTS.md of the contract part
 * describes them. Their types live here until that part is merged. They are
 * additions to protocol 1: none of them is sent to an app whose hub.status
 * does not list the feature, so the present app sees nothing new.
 */
export async function listVaults(options?: SendOptions): Promise<VaultInfo[]> {
  // Older hosts echo this opaque id and return the original seven fields.
  const reply = await send("vault.list" as never, { requestId: "state-" + newRequestId() } as never,
    { ...options, expectedReplyType: "vault.list.result" }) as unknown as { payload: { vaults: (Omit<VaultInfo, "id"> & { vaultId: string })[] } };
  return reply.payload.vaults.map(({ vaultId, ...vault }) => ({ id: vaultId, ...vault }));
}

/** The feeds of a vault for the Feeds tab: counts and names, no addresses. Nothing while locked. */
export async function feedCount(vaultId: string | undefined, options?: SendOptions): Promise<FeedCount> {
  const reply = await send("feed.count" as never, { requestId: newRequestId(), ...withVault(vaultId) } as never,
    { ...options, expectedReplyType: "feed.count.result" }) as unknown as { payload: FeedCount & { requestId?: string } };
  const { requestId: _id, ...count } = reply.payload;
  return count;
}

/** Re-exported for popup typing without a deep import. */
export type { ClipResultPayload, FeedResultPayload, HubStatusPayload };

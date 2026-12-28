/**
 * Contract test harness (F11, T012).
 *
 * Provides a mock host + assertion helpers so a fixture plugin can verify its
 * event and command contributions WITHOUT a running hub (research R6, SC-006).
 * The harness records host function calls and returns canned responses.
 */

import type {
  HostApi,
  HostError,
  ItemData,
  WriteOutcome,
  NetworkResponse,
  PluginEventType,
  Capability,
  DocumentSection,
} from "./types.ts";
import { checkApiRange, HOST_API_VERSION, validateManifest } from "./validate-manifest.ts";

/** A recorded host call made by the plugin under test. */
export interface HostCallRecord {
  fn: string;
  args: unknown[];
}

/** An ABI contract check result (RS-8 T021). */
export interface AbiCheckResult {
  /** The check name (e.g. "alloc-export", "manifest-valid", "undeclared-capability"). */
  name: string;
  /** Whether the check passed. */
  passed: boolean;
  /** A typed, human-readable reason when the check failed. */
  reason?: string;
}

/** The result of running the ABI contract checks against a plugin description. */
export interface AbiContractReport {
  /** Whether every check passed. */
  passed: boolean;
  /** One result per check, in evaluation order. */
  checks: AbiCheckResult[];
}

/**
 * The plugin description the ABI checks run against (RS-8 T021). It models the
 * contract surface an external author implements, without needing a compiled
 * WASM binary: the declared exports, the manifest, and the capabilities the
 * plugin actually calls.
 */
export interface AbiPluginDescription {
  /** The plugin manifest object (validated against the v1 schema). */
  manifest: unknown;
  /** The guest exports the plugin implements (e.g. "alloc", "init", "on_clip_saved"). */
  exports: string[];
  /**
   * The capabilities the plugin's handlers call (e.g. "commands.item.read").
   * Each must be declared in the manifest's capabilities; an undeclared call
   * fails the "undeclared-capability" check with a typed error naming it.
   */
  calledCapabilities: Capability[];
  /**
   * The command contributions the plugin declares (e.g. "echo"). Each must
   * have a matching `on_<name with underscores>` export.
   */
  commands?: string[];
}

/**
 * The guest exports the ABI REQUIRES (contracts/wasm-abi.md). A plugin missing
 * any of these is a load failure in the hub; the harness flags it here.
 */
export const REQUIRED_ABI_EXPORTS: readonly string[] = ["alloc", "dealloc", "init"];

/** The event wire-name -> export mapping (contracts/wasm-abi.md). */
export const EVENT_EXPORT_MAP: Readonly<Record<string, string>> = {
  "clip.saved": "on_clip_saved",
  "clip.classified": "on_clip_classified",
  "feed.item.upserted": "on_feed_item_upserted",
};

/** The export a command wires to: `on_<name with underscores>`. */
export function commandExportName(command: string): string {
  return `on_${command.replace(/-/g, "_")}`;
}

/** The export an event wires to: `on_<event wire-name with underscores>`. */
export function eventExportName(eventType: string): string {
  return EVENT_EXPORT_MAP[eventType] ?? `on_${eventType.replace(/\./g, "_")}`;
}

/** A job the mock host pretends the user started. */
export interface HarnessJob {
  /** The clips the plugin may read, with their text. Any other id is refused. */
  clips: ItemData[];
  /** Set to true, also half way, to act as if the user pressed Cancel. */
  cancelled?: boolean;
}

/** Options controlling the mock host's canned responses. */
export interface HarnessOptions {
  /** canned item data returned by readItem. */
  item?: ItemData;
  /** canned network response returned by networkRequest. */
  network?: NetworkResponse;
  /** canned state map returned by getState. */
  state?: Record<string, Uint8Array>;
  /**
   * The capabilities granted to the plugin under test (review R19). When set,
   * the mock host enforces them: a call whose required capability is not in
   * this list throws a `PermissionDenied` HostError, mirroring the hub, so a
   * plugin that forgets a capability fails in the harness instead of only in
   * the hub. When omitted, no grant enforcement is applied (the legacy
   * permissive behaviour).
   */
  grantedCapabilities?: Capability[];
  /**
   * The open job. Without one, `writeDocument` and `reportProgress` answer
   * PermissionDenied, as the hub does.
   */
  job?: HarnessJob;
}

/** The mock host + recording + assertion surface exposed to tests. */
export interface TestHarness {
  /** The mock HostApi a plugin under test can be handed. */
  host: HostApi;
  /** All host calls recorded so far, in order. */
  calls: HostCallRecord[];
  /** What the plugin handed over with writeDocument, joined per section. */
  document: Record<DocumentSection, string>;
  /** Dispatch an event to a registered handler; returns true if handled. */
  dispatchEvent(
    eventType: PluginEventType,
    payload: unknown,
    handler: (payload: never) => Promise<void> | void
  ): Promise<boolean>;
  /** Invoke a command handler; returns true if handled. */
  invokeCommand(
    commandName: string,
    args: unknown,
    handler: (args: never) => Promise<void> | void
  ): Promise<boolean>;
  /** Assert a host function was called at least once. */
  assertCalled(fn: string): void;
  /** Assert a host function was NOT called. */
  assertNotCalled(fn: string): void;
  /** Reset recorded calls. */
  reset(): void;
}

/** Create a fresh test harness with a mock host. */
export function createTestHarness(options: HarnessOptions = {}): TestHarness {
  const calls: HostCallRecord[] = [];
  const stateMap = new Map(Object.entries(options.state ?? {}));
  // Review R19: when grantedCapabilities is provided, the mock host enforces
  // them exactly as the hub does. When omitted, enforcement is off (legacy).
  const grantEnforcement = options.grantedCapabilities !== undefined;
  const granted = new Set<Capability>(options.grantedCapabilities ?? []);

  /** Throw a PermissionDenied HostError when `cap` is not granted (R19). */
  function requireGrant(cap: Capability): void {
    if (grantEnforcement && !granted.has(cap)) {
      const err: HostError = {
        code: "PermissionDenied",
        message: `capability '${cap}' is not granted`,
      };
      throw err;
    }
  }

  const document: Record<DocumentSection, string> = { style: "", cover: "", contents: "", body: "" };
  let jobBytes = 0;

  function refuse(code: HostError["code"], message: string): never {
    const err: HostError = { code, message };
    throw err;
  }

  function requireJob(cap?: Capability): HarnessJob {
    const { job } = options;
    if (!job) return refuse("PermissionDenied", "no job is open");
    if (job.cancelled) return refuse("Cancelled", "the user stopped the job");
    if (cap) requireGrant(cap);
    return job;
  }

  const host: HostApi = {
    async readItem(itemId: string, scope: "metadata" | "body"): Promise<ItemData> {
      calls.push({ fn: "readItem", args: [itemId, scope] });
      if (options.job) {
        // During a job the plugin reads the job's clips and nothing else.
        const clip = requireJob("jobs.clips.read").clips.find((c) => c.itemId === itemId);
        if (!clip) return refuse("PermissionDenied", "the clip is not part of this job");
        const { body, ...metadata } = clip;
        return scope === "body" ? { ...metadata, body: body ?? "" } : metadata;
      }
      // Review R19: mirror the hub's grant checks (FR-015).
      requireGrant("commands.item.read");
      if (scope === "body") requireGrant("vault.read");
      if (options.item) return options.item;
      const item: ItemData = { itemId, title: "mock", url: "https://example.invalid", savedAt: 0 };
      // Body is only returned when vault.read is granted (hub strips it otherwise).
      if (scope === "body" && (!grantEnforcement || granted.has("vault.read"))) {
        return { ...item, body: "mock-body" };
      }
      return item;
    },
    async proposeWrite(
      target: "state",
      path: string | undefined,
      content: string
    ): Promise<WriteOutcome> {
      calls.push({ fn: "proposeWrite", args: [target, path, content] });
      requireGrant("commands.write.propose");
      if ((target as string) === "vault") refuse("PermissionDenied", "no plugin can write to the vault");
      if (target !== "state") refuse("InvalidTarget", `unknown target '${String(target)}'`);
      return { applied: true, outcome: "state_updated" };
    },
    async networkRequest(
      url: string,
      method: string,
      headers?: Record<string, string>,
      body?: string
    ): Promise<NetworkResponse> {
      calls.push({ fn: "networkRequest", args: [url, method, headers, body] });
      requireGrant("network.request");
      if (options.network) return options.network;
      return { status: 200, headers: { "content-type": "text/plain" }, body: "mock" };
    },
    log(level: "debug" | "info" | "warn" | "error", message: string): void {
      calls.push({ fn: "log", args: [level, message] });
    },
    async getState(key: string): Promise<Uint8Array> {
      calls.push({ fn: "getState", args: [key] });
      return stateMap.get(key) ?? new Uint8Array();
    },
    async setState(key: string, value: Uint8Array): Promise<void> {
      calls.push({ fn: "setState", args: [key, value] });
      stateMap.set(key, value);
    },
    async writeDocument(section, html): Promise<void> {
      calls.push({ fn: "writeDocument", args: [section, html] });
      requireJob("jobs.document.write");
      if (!Object.hasOwn(document, section)) refuse("InvalidTarget", `unknown section '${section}'`);
      jobBytes += new TextEncoder().encode(html).length;
      if (jobBytes > ABI_RESOURCE_LIMITS.maxJobDocumentBytes) {
        refuse("QuotaExceeded", "the document is too large");
      }
      document[section] += html;
    },
    async reportProgress(done, total): Promise<void> {
      calls.push({ fn: "reportProgress", args: [done, total] });
      requireJob();
    },
  };

  const harness: TestHarness = {
    host,
    calls,
    document,
    async dispatchEvent(eventType, payload, handler) {
      calls.push({ fn: `dispatch:${eventType}`, args: [payload] });
      // Review R19: surface handler errors instead of swallowing them, so a
      // plugin bug fails the test loudly rather than returning false silently.
      await (handler as (p: unknown) => Promise<void> | void)(payload);
      return true;
    },
    async invokeCommand(commandName, args, handler) {
      calls.push({ fn: `invoke:${commandName}`, args: [args] });
      // Review R19: surface handler errors (see dispatchEvent).
      await (handler as (a: unknown) => Promise<void> | void)(args);
      return true;
    },
    assertCalled(fn: string): void {
      if (!calls.some((c) => c.fn === fn)) {
        throw new Error(`expected host call "${fn}" was never made`);
      }
    },
    assertNotCalled(fn: string): void {
      if (calls.some((c) => c.fn === fn)) {
        throw new Error(`host call "${fn}" was made but should not have been`);
      }
    },
    reset(): void {
      calls.length = 0;
      jobBytes = 0;
      document.style = document.cover = document.contents = document.body = "";
    },
  };

  return harness;
}
/**
 * Run the ABI contract checks against a plugin description (RS-8 T021).
 *
 * Checks (in evaluation order):
 * 1. `manifest-valid` — the manifest validates against the v1 schema.
 * 2. `api-range` — the manifest's apiRange admits the host API version.
 * 3. `required-exports` — the plugin exports `alloc`, `dealloc`, and `init`.
 * 4. `event-exports` — every granted `events.*` capability has its `on_*`
 *    export.
 * 5. `command-exports` — every declared command has its `on_<command>` export.
 * 6. `undeclared-capability` — every capability the plugin calls is declared
 *    in the manifest. A call to an undeclared capability fails with a typed
 *    error NAMING the capability.
 * 7. `limits-documented` — the resource limits (fuel, memory, table, state
 *    quotas, wasm size) are the ones the hub enforces (see
 *    docs/plugin-resource-limits.md); a check that the limits constant is
 *    present and sane.
 *
 * Returns a report with a per-check result; `passed` is true only when every
 * check passes.
 */
export async function checkAbiContract(
  description: AbiPluginDescription,
  hostVersion: string = HOST_API_VERSION,
): Promise<AbiContractReport> {
  const checks: AbiCheckResult[] = [];

  // 1. Manifest validity (ajv against the v1 schema).
  let manifestValid = false;
  let manifestErrors: string[] = [];
  try {
    const result = await validateManifest(description.manifest);
    manifestValid = result.valid;
    manifestErrors = result.errors;
  } catch (e) {
    manifestErrors = [`validator error: ${e instanceof Error ? e.message : String(e)}`];
  }
  checks.push({
    name: "manifest-valid",
    passed: manifestValid,
    ...(manifestValid ? {} : { reason: manifestErrors.join("; ") || "invalid manifest" }),
  });

  // 2. apiRange admits the host version.
  const manifestObj = (description.manifest ?? {}) as { apiRange?: string };
  const range = checkApiRange(manifestObj, hostVersion);
  checks.push({
    name: "api-range",
    passed: range.compatible,
    ...(range.compatible ? {} : { reason: range.reason ?? `apiRange excludes host ${hostVersion}` }),
  });

  // 3. Required ABI exports.
  const missing = REQUIRED_ABI_EXPORTS.filter((e) => !description.exports.includes(e));
  checks.push({
    name: "required-exports",
    passed: missing.length === 0,
    ...(missing.length === 0
      ? {}
      : { reason: `missing required ABI exports: ${missing.join(", ")}` }),
  });

  // 4. Event exports for granted events.* capabilities.
  const manifestCaps = Array.isArray((description.manifest as { capabilities?: unknown })?.capabilities)
    ? ((description.manifest as { capabilities: unknown[] }).capabilities as string[])
    : [];
  const eventTypeByCap: Record<string, string> = {
    "events.clip.saved": "clip.saved",
    "events.clip.classified": "clip.classified",
    "events.feed.item.upserted": "feed.item.upserted",
  };
  const missingEventExports = manifestCaps
    .filter((cap): cap is string => typeof cap === "string" && cap.startsWith("events."))
    .map((cap) => ({ cap, exportName: eventExportName(eventTypeByCap[cap] ?? cap) }))
    .filter(({ exportName }) => !description.exports.includes(exportName))
    .map(({ cap, exportName }) => `${cap} -> ${exportName}`);
  checks.push({
    name: "event-exports",
    passed: missingEventExports.length === 0,
    ...(missingEventExports.length === 0
      ? {}
      : { reason: `missing event exports: ${missingEventExports.join(", ")}` }),
  });

  // 5. Command exports for declared commands.
  const manifest = description.manifest as { commands?: {name:string}[]; previews?: unknown[] };
  const commands = [...new Set([
    ...(description.commands ?? []),
    ...(manifestValid ? manifest.commands?.map(c=>c.name) ?? [] : []),
    ...(manifestValid && manifest.previews?.length ? ["preview"] : []),
  ])];
  const missingCommandExports = commands
    .map((c) => ({ command: c, exportName: commandExportName(c) }))
    .filter(({ exportName }) => !description.exports.includes(exportName))
    .map(({ command, exportName }) => `${command} -> ${exportName}`);
  checks.push({
    name: "command-exports",
    passed: missingCommandExports.length === 0,
    ...(missingCommandExports.length === 0
      ? {}
      : { reason: `missing command exports: ${missingCommandExports.join(", ")}` }),
  });

  // 6. Undeclared capability calls (typed error naming the capability).
  const declared = new Set<string>(manifestCaps);
  const undeclared = description.calledCapabilities.filter((c) => !declared.has(c));
  checks.push({
    name: "undeclared-capability",
    passed: undeclared.length === 0,
    ...(undeclared.length === 0
      ? {}
      : {
          reason:
            `plugin calls undeclared capabilities: ${undeclared.join(", ")}` +
            ` (declare them in the manifest's capabilities)`,
        }),
  });

  // 7. Documented resource limits are present + sane (the hub's enforced
  //    values; see docs/plugin-resource-limits.md).
  const limitsOk =
    ABI_RESOURCE_LIMITS.fuelPerInvocation > 0 &&
    ABI_RESOURCE_LIMITS.memoryLimitBytes > 0 &&
    ABI_RESOURCE_LIMITS.maxTableElements > 0 &&
    ABI_RESOURCE_LIMITS.maxWasmBytes > 0;
  checks.push({
    name: "limits-documented",
    passed: limitsOk,
    ...(limitsOk
      ? {}
      : { reason: "resource limit constants are missing or non-positive" }),
  });

  return { passed: checks.every((c) => c.passed), checks };
}

/**
 * The resource limits the hub enforces (RS-8 T023 / docs/plugin-resource-limits.md),
 * mirroring the Rust constants in crates/plugin-host/src/{sandbox,state}.rs.
 * A plugin exceeding any of these traps or is refused by the hub; the harness
 * surfaces them so an external author can design against them.
 */
export const ABI_RESOURCE_LIMITS = {
  /** Fuel budget per invocation (sandbox.rs FUEL_PER_INVOCATION). */
  fuelPerInvocation: 2_000_000_000,
  /** Linear-memory cap (sandbox.rs MEMORY_LIMIT_BYTES, 16 MiB). */
  memoryLimitBytes: 16 * 1024 * 1024,
  /** Table-element cap (sandbox.rs MAX_TABLE_ELEMENTS, 10,000). */
  maxTableElements: 10_000,
  /** WASM size cap (sandbox.rs MAX_WASM_BYTES, 32 MiB). */
  maxWasmBytes: 32 * 1024 * 1024,
  /** Per-value state byte quota (state.rs MAX_KEY_BYTES, 64 KiB). */
  maxKeyBytes: 64 * 1024,
  /** Per-key length cap (state.rs MAX_KEY_LEN, 256 bytes). */
  maxKeyLen: 256,
  /** Per-plugin total state quota (state.rs MAX_PLUGIN_TOTAL_BYTES, 10 MiB). */
  maxPluginTotalBytes: 10 * 1024 * 1024,
  /** Document text per call (jobs.rs MAX_STEP_DOCUMENT_BYTES, 16 MiB). */
  maxStepDocumentBytes: 16 * 1024 * 1024,
  /** Document text per job (jobs.rs MAX_JOB_DOCUMENT_BYTES, 96 MiB). */
  maxJobDocumentBytes: 96 * 1024 * 1024,
} as const;

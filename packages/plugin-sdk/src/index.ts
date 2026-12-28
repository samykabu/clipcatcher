/**
 * ClipCatcher plugin SDK — main barrel (F11).
 *
 * Exports the type definitions, manifest validator, and contract test harness
 * for external plugin repositories.
 */

export * from "./types.ts";
export { validateManifest, checkApiRange, HOST_API_VERSION } from "./validate-manifest.ts";
export type { ManifestValidationResult, ApiRangeCheckResult } from "./validate-manifest.ts";
export {
  createTestHarness,
  checkAbiContract,
  ABI_RESOURCE_LIMITS,
  REQUIRED_ABI_EXPORTS,
  EVENT_EXPORT_MAP,
  commandExportName,
  eventExportName,
} from "./test-harness.ts";
export type {
  TestHarness,
  HarnessOptions,
  HarnessJob,
  HostCallRecord,
  AbiCheckResult,
  AbiContractReport,
  AbiPluginDescription,
} from "./test-harness.ts";
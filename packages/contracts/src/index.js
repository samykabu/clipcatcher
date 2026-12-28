/**
 * ClipCatcher shared contracts — TypeScript mirror of packages/contracts/schemas.
 *
 * Source of truth: the JSON Schemas under schemas/ (bridge/v1, events/v1,
 * plugin-manifest/v1). Keep this file in sync when schemas change.
 *
 * Bridge framing (all bridge messages): 4-byte little-endian payload length +
 * UTF-8 JSON of one envelope message.
 */
/** Current bridge protocol major version carried by every envelope. */
export const BRIDGE_PROTOCOL_VERSION = 1;
/** Maximum payload sizes enforced by host and hub (bytes). */
export const MAX_BRIDGE_MESSAGE_BYTES = 2 * 1024 * 1024; // 2 MiB
export const MAX_MARKDOWN_BYTES = 1 * 1024 * 1024; // 1 MiB for clip.save markdown
/** Bounds of the additive vault messages (BRIDGE-VAULTS.md). */
export const MAX_VAULTS = 64;
export const MAX_WAITING_ITEMS = 100;
export const MAX_FEED_ITEMS = 200;

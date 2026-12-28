/**
 * Validates one framed bridge reply (issue 13): reads the complete reply the
 * test-handshake script pipes in on stdin and checks it against the bridge v1
 * envelope schema (packages/contracts) via the shared envelope-validator.mjs.
 * Exits 0 when valid, 1 otherwise.
 *
 * Usage: node scripts/validate-envelope.mjs < reply.json
 * (or:  Get-Content reply.json | node scripts/validate-envelope.mjs)
 *
 * This file is safe to import: no stdin read or process exit happens at
 * import time (issue 13 r4).
 */
import { readFileSync } from "node:fs";
import { pathToFileURL } from "node:url";
import { validateBridgeEnvelope, formatSchemaErrors } from "./envelope-validator.mjs";

export function validateEnvelopeFromStdin() {
  let raw = "";
  try {
    raw = readFileSync(0, "utf8"); // stdin
  } catch {
    console.error("FAIL: could not read reply from stdin");
    return 1;
  }

  let reply;
  try {
    reply = JSON.parse(raw);
  } catch (err) {
    console.error(`FAIL: reply is not valid JSON: ${err.message}`);
    return 1;
  }

  const result = validateBridgeEnvelope(reply);
  if (!result.valid) {
    console.error("FAIL: reply does not match the bridge v1 envelope schema:");
    for (const line of formatSchemaErrors(result.errors)) {
      console.error(`  - ${line}`);
    }
    return 1;
  }

  console.log("OK: reply matches the bridge v1 envelope schema");
  return 0;
}

// Run only when executed directly (node scripts/validate-envelope.mjs),
// never when imported by the handshake runner or tests.
if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) {
  process.exitCode = validateEnvelopeFromStdin();
}

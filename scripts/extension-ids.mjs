import { readFileSync } from "node:fs";

/** The extension IDs that may talk to the desktop app. Empty entries are not published yet. */
export function readExtensionIds(file = new URL("extension-ids.json", import.meta.url), extra = process.env.CLIPPERFEED_EXTENSION_ID) {
  const ids = { ...JSON.parse(readFileSync(file, "utf8")), ...(extra ? { extra } : {}) };
  for (const [name, id] of Object.entries(ids)) {
    if (id !== "" && !/^[a-p]{32}$/.test(id)) throw new Error(`${name} is not a 32-character extension ID (letters a to p).`);
  }
  if (!Object.values(ids).some(Boolean)) throw new Error("scripts/extension-ids.json has no extension ID.");
  return ids;
}

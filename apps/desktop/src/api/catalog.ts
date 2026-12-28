// The plugin catalog. One function per command; see contract/commands.ts.
import { call } from "./client.ts";
import type { In } from "./contract/commands";

/** Configured or not, fresh, offline or expired. */
export const catalogStatus = () => call("catalog_status", {});
/** Fetch and check the signed index. */
export const catalogRefresh = () => call("catalog_refresh", {});
/** Search the catalog on this computer. */
export const catalogPage = (input: In<"catalog_page">) => call("catalog_page", input);
/** One catalog plugin with its write-up. */
export const catalogEntry = (input: In<"catalog_entry">) => call("catalog_entry", input);
/** Download, check and install; it starts off. */
export const catalogInstall = (input: In<"catalog_install">) => call("catalog_install", input);

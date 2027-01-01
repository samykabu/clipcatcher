// One command in, one answer out: the rules every command shares live here.
import { COMMANDS } from "../../api/contract/commands.ts";
import type { CommandName } from "../../api/contract/commands";
import type { Handlers } from "./ctx";
import { sleep } from "./session.ts";
import type { World } from "./types";
import { clone, fail, isCommandError } from "./util.ts";
import { LOCKING, findVault } from "./world.ts";

/**
 * Commands that only read, or only open something on the computer. The
 * `errors` switch leaves these alone; every other command counts as changing something.
 */
const READS: readonly CommandName[] = [
  "app_info", "app_settings_get", "app_open_address", "app_reveal_data_folder", "app_pick_folder", "app_pick_file",
  "browser_connections", "vaults_list", "session_get", "vault_scan", "obsidian_vaults", "obsidian_scan", "obsidian_import_state", "obsidian_import_start", "obsidian_import_pause", "obsidian_import_resume",
  "obsidian_import_stop", "obsidian_import_retry", "obsidian_import_dismiss", "obsidian_import_report", "vault_reveal", "vault_open", "vault_lock",
  "vault_unlock", "flush_done", "flush_state", "app_quit", "passphrase_check", "lock_settings_get", "waiting_clips", "waiting_clip_get", "encryption_status",
  "encrypt_check", "encrypt_plan", "migration_files", "jobs_list", "job_pause", "job_resume", "job_cancel",
  "folders_tree", "folder_reveal", "folder_protect_check", "folder_unlock", "folder_lock", "folder_protection_status", "folder_arrivals_retry", "folder_job_files", "clips_page", "clips_groups", "clip_get", "clip_show_in_folder", "trash_reveal",
  "tags_list", "other_notes", "other_note_get", "clip_titles", "clip_links", "clip_by_title", "views_list",
  "canvases_list", "canvas_get", "categories_list", "feeds_list", "feeds_counts", "feed_find", "opml_preview",
  "articles_page", "articles_groups", "article_get", "home_overview", "home_plan", "search_page", "search_words",
  "switcher_find", "searches_list", "layout_get", "vault_settings_get", "plugins_list", "plugin_get", "plugin_update_check", "contributions",
  "plugin_run", "plugin_run_cancel", "plugin_preview", "catalog_status", "catalog_refresh", "catalog_page",
  "catalog_entry", "pdf_plan", "pdf_pages", "pdf_job", "pdf_stop", "pdf_show", "agents_get", "agent_client_setup",
  // Updating the app changes nothing in a vault.
  "update_state", "update_check", "update_download", "update_cancel", "update_later", "update_install", "whats_new", "whats_new_seen",
];
const READ_SET = new Set<string>(READS);

export function isRead(name: string): boolean {
  return READ_SET.has(name);
}

function has(name: string, code: string): boolean {
  return (COMMANDS[name as CommandName]?.errors ?? "").split(", ").includes(code);
}

/** The checks that come before a handler runs. */
function gate(w: World, name: CommandName, input: Record<string, unknown>): void {
  const sw = w.sw.current;
  const scope = COMMANDS[name].scope;
  const vaultId = input.vaultId;
  if (scope === "vault") {
    if (typeof vaultId !== "string" || vaultId === "") fail("invalid_input", "No vault was named for this action.", { kind: "field", field: "vaultId" });
    if (vaultId !== w.openVaultId || w.switchingTo || input.generation !== undefined && input.generation !== w.generation) {
      fail("vault_changed", "Another vault is open now.", { kind: "vault", openVaultId: w.openVaultId });
    }
    const v = findVault(w, vaultId);
    if (!v) return fail("vault_changed", "Another vault is open now.", { kind: "vault", openVaultId: w.openVaultId });
    if (v.missing) fail("vault_unavailable", "This vault's folder cannot be found.");
    if (v.locked) fail("vault_locked", "This vault is locked.");
    if (w.owed) fail("vault_busy", LOCKING);
  } else if (scope === "named" || (scope === "either" && vaultId !== undefined && vaultId !== null)) {
    if (typeof vaultId !== "string" || vaultId === "") fail("invalid_input", "No vault was named for this action.", { kind: "field", field: "vaultId" });
    if (!findVault(w, vaultId)) fail("not_found", "That vault is not in the list.");
  }
  if (sw.noCatalog && has(name, "catalog_unavailable")) fail("catalog_unavailable", "The catalog is not available yet.");
  if (sw.offline && has(name, "offline")) fail("offline", "This computer is offline. Try again when it is connected.");
  if (sw.readOnly && scope === "vault" && has(name, "vault_read_only")) fail("vault_read_only", "This vault can only be read.");
  if (sw.errors > 0 && !isRead(name)) {
    w.commands += 1;
    if (sw.errors === 1 || w.commands % sw.errors === 0) fail("storage_failure", "The change could not be saved. Try again.");
  }
}

export async function dispatch(w: World, handlers: Handlers, name: string, args: unknown): Promise<unknown> {
  await sleep(w, w.sw.current.slow);
  try {
    if (!Object.prototype.hasOwnProperty.call(COMMANDS, name) || !Object.prototype.hasOwnProperty.call(handlers, name)) {
      fail("internal", "Unknown command");
    }
    const given = (args as { request?: unknown } | null | undefined)?.request;
    const input = (given !== null && typeof given === "object" ? given : {}) as Record<string, unknown>;
    gate(w, name as CommandName, input);
    const run = handlers[name as CommandName] as (input: unknown, w: World) => unknown;
    return clone(await run(clone(input), w));
  } catch (error) {
    if (isCommandError(error)) throw error;
    // A bug in the mock. The text of the bug stays in the console, as it would in the hub's log.
    console.error("[mock]", name, error);
    throw { code: "internal", message: "Something went wrong in the app." };
  }
}

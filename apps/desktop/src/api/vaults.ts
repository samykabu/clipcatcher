// The list of vaults and the open session. One function per command; see contract/commands.ts.
import { call } from "./client.ts";
import type { In } from "./contract/commands";

/** Every listed vault with its state. No clip titles or feed names. */
export const vaultsList = () => call("vaults_list", {});
/** The open vault, its state and the generation number. */
export const sessionGet = () => call("session_get", {});
/** Look at a folder before adding it: files found, already a vault, synced. */
export const vaultScan = (input: In<"vault_scan">) => call("vault_scan", input);
/** Make a new vault, encrypted when a passphrase is given. */
export const vaultCreate = (input: In<"vault_create">) => call("vault_create", input);
/** List an existing folder as a vault. Never converts or encrypts anything. */
export const vaultAdd = (input: In<"vault_add">) => call("vault_add", input);
/** New name in the list; the folder on disk keeps its name. */
export const vaultRename = (input: In<"vault_rename">) => call("vault_rename", input);
/** Take a vault off the list. Files stay; refused for the open vault. */
export const vaultRemove = (input: In<"vault_remove">) => call("vault_remove", input);
/** Put a removed vault back on the list. */
export const vaultRemoveUndo = (input: In<"vault_remove_undo">) => call("vault_remove_undo", input);
/** Show the vault folder in Explorer. */
export const vaultReveal = (input: In<"vault_reveal">) => call("vault_reveal", input);
/** Switch the window to this vault. A locked one opens as locked. */
export const vaultOpen = (input: In<"vault_open">) => call("vault_open", input);

// "Import from Obsidian". The new vault is made with `vaultCreate` first.
/** The vaults in Obsidian's own list, last opened first. */
export const obsidianVaults = () => call("obsidian_vaults", {});
/** What would come over, and whether there is room for it. */
export const obsidianScan = (input: In<"obsidian_scan">) => call("obsidian_scan", input);
export const obsidianImportState = () => call("obsidian_import_state", {});
/** Start copying into a new, empty vault. Progress arrives as `obsidian-import`. */
export const obsidianImportStart = (input: In<"obsidian_import_start">) => call("obsidian_import_start", input);
export const obsidianImportPause = () => call("obsidian_import_pause", {});
export const obsidianImportResume = (input: In<"obsidian_import_resume">) => call("obsidian_import_resume", input);
/** Stop, and remove the unfinished copy. */
export const obsidianImportStop = () => call("obsidian_import_stop", {});
/** Try what was not copied again. */
export const obsidianImportRetry = (input: In<"obsidian_import_retry">) => call("obsidian_import_retry", input);
export const obsidianImportDismiss = () => call("obsidian_import_dismiss", {});
export const obsidianImportReport = (input: In<"obsidian_import_report">) => call("obsidian_import_report", input);

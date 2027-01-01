// Folders of the open vault. One function per command; see contract/commands.ts.
import { call } from "./client.ts";
import type { FolderTree } from "./contract/clips";
import type { In } from "./contract/commands";
import { noteOpenFolders, repath } from "./session.ts";

/** The protected folders that are open are remembered by path, in memory: see "protected folders" in session.ts. */
const seen = (tree: FolderTree): FolderTree => { noteOpenFolders(tree.folders.filter((folder) => folder.protection === "open" || folder.protection === "converting").map((folder) => folder.path)); return tree; };

/** Every folder with counts, default and recent folders. */
export const foldersTree = (input: In<"folders_tree">) => call("folders_tree", input).then(seen);
/** New folder. */
export const folderAdd = (input: In<"folder_add">) => call("folder_add", input);
/** Rename a folder. */
export const folderRename = (input: In<"folder_rename">) => call("folder_rename", input).then(tree => {
  repath(input.path, input.path.slice(0, input.path.lastIndexOf("/") + 1) + input.name);
  return seen(tree);
});
/** Move a folder under another; a move into itself is refused. */
export const folderMove = (input: In<"folder_move">) => call("folder_move", input).then(tree => {
  repath(input.path, [input.parent, input.path.split("/").at(-1)].filter(Boolean).join("/"));
  return seen(tree);
});
/** Remove a folder. Its clips move to Inbox; no file is deleted. */
export const folderDelete = (input: In<"folder_delete">) => call("folder_delete", input);
/** Use this folder for the next clip. */
export const folderSetDefault = (input: In<"folder_set_default">) => call("folder_set_default", input);
/** Show the folder in Explorer. */
export const folderReveal = (input: In<"folder_reveal">) => call("folder_reveal", input);
/** What protecting this folder would seal, and what stops it. Writes nothing. */
export const folderProtectCheck = (input: In<"folder_protect_check">) => call("folder_protect_check", input);
/** Take the folder's password and show its recovery key. Nothing is on disk yet. */
export const folderProtectSetup = (input: In<"folder_protect_setup">) => call("folder_protect_setup", input);
/** The owner typed the recovery key back: write the key files and seal the folder's files as a job. */
export const folderProtectStart = (input: In<"folder_protect_start">) => call("folder_protect_start", input);
/** Forget a password and recovery key that were not confirmed. */
export const folderProtectCancel = (input: In<"folder_protect_cancel">) => call("folder_protect_cancel", input);
/** Open a protected folder with its password, recovery key or Windows Hello. A paused job of the folder goes on. */
export const folderUnlock = (input: In<"folder_unlock">) => call("folder_unlock", input).then(seen);
/** Drop the folder's key: the window writes first, a job of the folder pauses, and the session gets a higher generation. */
export const folderLock = (input: In<"folder_lock">) => call("folder_lock", input);
/** State, progress, last result and Hello of one protected folder, locked or open. */
export const folderProtectionStatus = (input: In<"folder_protection_status">) => call("folder_protection_status", input);
/** Wrap the folder's key with a new password. */
export const folderPasswordChange = (input: In<"folder_password_change">) => call("folder_password_change", input);
/** Make a new recovery key for the folder. It takes effect at folder_recovery_confirm. */
export const folderRecoveryNew = (input: In<"folder_recovery_new">) => call("folder_recovery_new", input);
/** The owner typed the folder's new recovery key back: it now counts. */
export const folderRecoveryConfirm = (input: In<"folder_recovery_confirm">) => call("folder_recovery_confirm", input);
/** Keep the folder's old recovery key. */
export const folderRecoveryCancel = (input: In<"folder_recovery_cancel">) => call("folder_recovery_cancel", input);
/** Turn Windows Hello on or off for this folder on this computer. */
export const folderHelloSet = (input: In<"folder_hello_set">) => call("folder_hello_set", input);
/** Remove the protection as a job: the folder must be open and its secret is asked again. */
export const folderUnprotectStart = (input: In<"folder_unprotect_start">) => call("folder_unprotect_start", input);
/** Notes that wait to be encrypted, for example because another program has them open, are tried now. */
export const folderArrivalsRetry = () => call("folder_arrivals_retry", {});
/** Files of the folder's last run by outcome, with the reason. */
export const folderJobFiles = (input: In<"folder_job_files">) => call("folder_job_files", input);

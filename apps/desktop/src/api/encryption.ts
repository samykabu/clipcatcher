// Encrypting a vault, the migration and long jobs. One function per command; see contract/commands.ts.
import { call } from "./client.ts";
import type { In } from "./contract/commands";

/** None, partial or full; the running job; the last result. */
export const encryptionStatus = (input: In<"encryption_status">) => call("encryption_status", input);
/** Give a plain vault a passphrase and recovery key. Encrypts no file yet. */
export const encryptionSetup = (input: In<"encryption_setup">) => call("encryption_setup", input);
/** Checks before encrypting: space, problems, what will change. */
export const encryptCheck = (input: In<"encrypt_check">) => call("encrypt_check", input);
/** The files that will change, are uncertain, or stay untouched. */
export const encryptPlan = (input: In<"encrypt_plan">) => call("encrypt_plan", input);
/** Start or continue encrypting existing files. */
export const encryptStart = (input: In<"encrypt_start">) => call("encrypt_start", input);
/** Stop encrypting this vault: back to plain Markdown in place. */
export const decryptStart = (input: In<"decrypt_start">) => call("decrypt_start", input);
/** Re-encrypt everything with a new key. */
export const rekeyStart = (input: In<"rekey_start">) => call("rekey_start", input);
/** Write a plain Markdown copy into a folder the owner chose. */
export const exportPlainStart = (input: In<"export_plain_start">) => call("export_plain_start", input);
/** Files of the last run by outcome, with the reason. */
export const migrationFiles = (input: In<"migration_files">) => call("migration_files", input);
/** Try failed files again. */
export const migrationRetry = (input: In<"migration_retry">) => call("migration_retry", input);
/** Forget the last result. */
export const migrationDismiss = (input: In<"migration_dismiss">) => call("migration_dismiss", input);
/** Long work that is running or paused. */
export const jobsList = (input: In<"jobs_list">) => call("jobs_list", input);
/** Pause a job that can pause. */
export const jobPause = (input: In<"job_pause">) => call("job_pause", input);
/** Continue a paused job. */
export const jobResume = (input: In<"job_resume">) => call("job_resume", input);
/** Stop a job. A migration stops between two files. */
export const jobCancel = (input: In<"job_cancel">) => call("job_cancel", input);

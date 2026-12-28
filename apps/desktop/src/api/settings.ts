// Settings kept with a vault, and what the app learned. One function per command; see contract/commands.ts.
import { call } from "./client.ts";
import type { In } from "./contract/commands";

/** Settings kept with this vault. */
export const vaultSettingsGet = (input: In<"vault_settings_get">) => call("vault_settings_get", input);
/** Change some vault settings; answers all of them. */
export const vaultSettingsSet = (input: In<"vault_settings_set">) => call("vault_settings_set", input);
/** Clear the reading history. */
export const learningClear = (input: In<"learning_clear">) => call("learning_clear", input);
/** Reset suggestions. */
export const learningReset = (input: In<"learning_reset">) => call("learning_reset", input);
/** Undo a clear or reset. */
export const learningUndo = (input: In<"learning_undo">) => call("learning_undo", input);

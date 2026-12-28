// Installed plugins and what they offer. One function per command; see contract/commands.ts.
import { call } from "./client.ts";
import type { In } from "./contract/commands";

/** Installed plugins and their state in the named vault. */
export const pluginsList = (input: In<"plugins_list">) => call("plugins_list", input);
/** One plugin's page: permissions, places, forms, update. */
export const pluginGet = (input: In<"plugin_get">) => call("plugin_get", input);
/** Add a plugin from a folder. Not checked; starts off. */
export const pluginAddFolder = (input: In<"plugin_add_folder">) => call("plugin_add_folder", input);
/** Turn a plugin on or off for the app. */
export const pluginSetEnabled = (input: In<"plugin_set_enabled">) => call("plugin_set_enabled", input);
/** Remove a plugin and its settings. */
export const pluginDelete = (input: In<"plugin_delete">) => call("plugin_delete", input);
/** Put a removed plugin back. */
export const pluginDeleteUndo = (input: In<"plugin_delete_undo">) => call("plugin_delete_undo", input);
/** Allow a plugin in this vault, once or always. */
export const pluginAllow = (input: In<"plugin_allow">) => call("plugin_allow", input);
/** Take the permission back for this vault. */
export const pluginTakeBack = (input: In<"plugin_take_back">) => call("plugin_take_back", input);
/** Look for newer versions. */
export const pluginUpdateCheck = (input: In<"plugin_update_check">) => call("plugin_update_check", input);
/** Install an update; one that wants more needs allowMore. */
export const pluginUpdate = (input: In<"plugin_update">) => call("plugin_update", input);
/** Save a plugin's settings, checked against its fields. */
export const pluginSettingsSet = (input: In<"plugin_settings_set">) => call("plugin_settings_set", input);
/** Keep or forget the options for next time. */
export const pluginOptionsRemember = (input: In<"plugin_options_remember">) => call("plugin_options_remember", input);
/** What plugins offer in each place, here and now. */
export const contributions = (input: In<"contributions">) => call("contributions", input);
/** Pin a plugin command to a bar, at most four. */
export const contributionPin = (input: In<"contribution_pin">) => call("contribution_pin", input);
/** Run a plugin command and get its one result. */
export const pluginRun = (input: In<"plugin_run">) => call("plugin_run", input);
/** Stop a running command; its result is dropped. */
export const pluginRunCancel = (input: In<"plugin_run_cancel">) => call("plugin_run_cancel", input);
/** Ask a plugin to draw its preview; cleaned by the hub. */
export const pluginPreview = (input: In<"plugin_preview">) => call("plugin_preview", input);
/** Write a finished plugin file where the owner chose. */
export const pluginFileSave = (input: In<"plugin_file_save">) => call("plugin_file_save", input);

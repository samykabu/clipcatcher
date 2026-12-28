// The app itself: settings, choosers, browser connections. One function per command; see contract/commands.ts.
import { call } from "./client.ts";
import type { In } from "./contract/commands";

/** Version, data folder, what this build can do, first run done. */
export const appInfo = () => call("app_info", {});
/** Settings that belong to the app. */
export const appSettingsGet = () => call("app_settings_get", {});
/** Change some app settings; answers all of them. */
export const appSettingsSet = (input: In<"app_settings_set">) => call("app_settings_set", input);
/** Open an http(s) address in the default browser. */
export const appOpenAddress = (input: In<"app_open_address">) => call("app_open_address", input);
/** Show the app's data folder in Explorer. */
export const appRevealDataFolder = () => call("app_reveal_data_folder", {});
/** Windows folder chooser; null path when cancelled. */
export const appPickFolder = (input: In<"app_pick_folder">) => call("app_pick_folder", input);
/** Windows open or save chooser; null path when cancelled. */
export const appPickFile = (input: In<"app_pick_file">) => call("app_pick_file", input);
/** Chrome and Edge: registered, connected, last seen. */
export const browserConnections = () => call("browser_connections", {});
/** Register the native host for a browser and open its store page. */
export const browserConnect = (input: In<"browser_connect">) => call("browser_connect", input);
/** Remove the native host registration for a browser. */
export const browserDisconnect = (input: In<"browser_disconnect">) => call("browser_disconnect", input);
/** Where the app stands with updating itself. */
export const updateState = () => call("update_state", {});
/** Check now. Always answers with the state; what went wrong is in its `problem`. */
export const updateCheck = () => call("update_check", {});
/** Update now: start the download and answer at once. */
export const updateDownload = () => call("update_download", {});
/** Stop the download. The version stays on offer. */
export const updateCancel = () => call("update_cancel", {});
/** Later: no mark for this version in this run. */
export const updateLater = () => call("update_later", {});
/** Restart to update. Answers only when refused. */
export const updateInstall = (input: In<"update_install">) => call("update_install", input);
/** The version that runs and, when there is news, the version last seen. */
export const whatsNew = () => call("whats_new", {});
/** The release notes were shown: not again by themselves. */
export const whatsNewSeen = () => call("whats_new_seen", {});
/** Quit, as from the tray. The window writes first; unwritten changes keep the app open unless `unsaved` is "close". */
export const appQuit = (input: In<"app_quit">) => call("app_quit", input);

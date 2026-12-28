// Agent access: the local server and its keys. One function per command; see contract/commands.ts.
import { call } from "./client.ts";
import type { In } from "./contract/commands";

/** Server state, address and keys. */
export const agentsGet = () => call("agents_get", {});
/** Turn the server on or off, change the port. */
export const agentsSet = (input: In<"agents_set">) => call("agents_set", input);
/** Make a key for some folders of its vaults; the secret is given once. */
export const agentKeyAdd = (input: In<"agent_key_add">) => call("agent_key_add", input);
/** Change what a key may do, in which vaults and in which folders. */
export const agentKeyChange = (input: In<"agent_key_change">) => call("agent_key_change", input);
/** Revoke a key at once; undo for a short time. */
export const agentKeyRemove = (input: In<"agent_key_remove">) => call("agent_key_remove", input);
/** Make a revoked key work again. */
export const agentKeyRemoveUndo = (input: In<"agent_key_remove_undo">) => call("agent_key_remove_undo", input);
/** Open the editor's own add-server link. */
export const agentClientSetup = (input: In<"agent_client_setup">) => call("agent_client_setup", input);

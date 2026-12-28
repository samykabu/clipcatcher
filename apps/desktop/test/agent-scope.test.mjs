// Which folders an AI key reaches: the form's plain logic, the list's sentences, and the mock's side of the contract.
import assert from "node:assert/strict";
import test from "node:test";
import { call } from "../src/api/client.ts";
import { installMock, manualClock } from "../src/mock/index.ts";
import {
  NOTHING, actsPhrase, choicesOf, coveredBy, folderRows, keepTicks, reachNotes, reachOf, reachText, reachesNothing, scopeInputs, tick, tidy, worksOnClips,
} from "../src/views/settings/agentScope.ts";

const items = (...list) => list.map((entry) => typeof entry === "string" ? { path: entry, protection: "normal" } : { path: entry[0], protection: entry[1] });
const FOLDERS = { vaultId: "v1", memory: "normal", items: items("Tech", "Tech/Rust", "Tech/Rust/Async", ["Tech/Secret", "locked"], "Recipes", ["Private", "locked"], "Private/Diary", ["Family", "open"], "عربي", "عربي/تقنية", "Loose/Leaf") };
FOLDERS.items.find((item) => item.path === "Private/Diary").protection = "locked";
const rows = folderRows(FOLDERS.items);
const row = (path) => rows.find((r) => r.path === path);

test("folders become an indented list, parents first and each level by name", () => {
  assert.deepEqual(rows.map((r) => [r.path, r.depth, r.name]), [
    ["Family", 0, "Family"], ["Loose/Leaf", 0, "Loose/Leaf"], ["Private", 0, "Private"], ["Private/Diary", 1, "Diary"], ["Recipes", 0, "Recipes"],
    ["Tech", 0, "Tech"], ["Tech/Rust", 1, "Rust"], ["Tech/Rust/Async", 2, "Async"], ["Tech/Secret", 1, "Secret"], ["عربي", 0, "عربي"], ["عربي/تقنية", 1, "تقنية"],
  ]);
});

test("a ticked folder includes the folders inside it, but a normal folder never brings a protected one", () => {
  assert.equal(coveredBy(rows, ["Tech"], row("Tech/Rust/Async")), "Tech");
  assert.equal(coveredBy(rows, ["Tech/Rust"], row("Tech/Rust/Async")), "Tech/Rust");
  assert.equal(coveredBy(rows, ["Tech"], row("Tech/Secret")), null, "protected inside normal stays its own choice");
  assert.equal(coveredBy(rows, ["Private"], row("Private/Diary")), "Private", "a protected folder includes what is inside it");
  assert.equal(coveredBy(rows, ["Tech"], row("Recipes")), null);
  assert.deepEqual(tick(rows, ["Tech/Rust", "Recipes"], "Tech", true), ["Recipes", "Tech"], "ticking the parent drops the child");
  assert.deepEqual(tick(rows, ["Tech", "Tech/Secret"], "Tech", false), ["Tech/Secret"]);
  assert.deepEqual(tick(rows, ["Tech"], "Tech/Secret", true), ["Tech", "Tech/Secret"]);
  assert.deepEqual(tidy(rows, ["Gone", "Tech/Rust/Async", "Tech/Rust"]), ["Tech/Rust"], "unknown folders and included ones go");
});

test("what is sent: folders only for the open vault, with the protection the form showed", () => {
  const choices = { v1: { mode: "only", memory: true, ticked: ["Tech", "Private", "Tech/Rust"], chosen: 0 }, v2: { mode: "only", memory: false, ticked: [], chosen: 2 } };
  assert.deepEqual(scopeInputs(["v1", "v2", "v3"], choices, FOLDERS), [
    { vaultId: "v1", mode: "only", memory: true, memoryProtection: "normal", folders: [{ path: "Private", protection: "locked" }, { path: "Tech", protection: "normal" }] },
    { vaultId: "v2", mode: "only", memory: false },
    { vaultId: "v3", mode: "only", memory: false },
  ]);
  assert.ok(!("folders" in scopeInputs(["v2"], choices, FOLDERS)[0]), "never folders for a vault that is not open");
  assert.deepEqual(scopeInputs(["v1"], { v1: { ...choices.v1, mode: "all" } }, FOLDERS)[0].folders, [], "all folders names none");
  assert.deepEqual(scopeInputs(["v1"], choices, null), [{ vaultId: "v1", mode: "only", memory: true }], "no vault open: nothing can be named");
});

test("a key with a clip permission must reach something somewhere", () => {
  assert.equal(worksOnClips(["manage_feeds"]), false);
  assert.equal(worksOnClips(["manage_feeds", "search"]), true);
  assert.equal(reachesNothing(["v1"], {}, FOLDERS), true);
  assert.equal(reachesNothing(["v1"], { v1: { ...NOTHING, memory: true } }, FOLDERS), false);
  assert.equal(reachesNothing(["v1"], { v1: { ...NOTHING, mode: "all" } }, FOLDERS), false);
  assert.equal(reachesNothing(["v1"], { v1: { ...NOTHING, ticked: ["Tech"] } }, FOLDERS), false);
  assert.equal(reachesNothing(["v1", "v2"], { v2: { ...NOTHING, chosen: 2 } }, FOLDERS), false, "folders chosen earlier in another vault count");
  assert.equal(reachesNothing(["v1", "v2"], { v2: { ...NOTHING, chosen: 0 } }, FOLDERS), true);
});

const key = (more) => ({ id: "k", name: "K", acts: ["read_clips", "search"], hint: "abcd", createdAt: 0, lastUsedAt: null, vaults: ["v1"], scopes: [], ...more });
const scope = (more) => ({ vaultId: "v1", mode: "only", memory: false, folders: [], gone: 0, chosen: 0, ...more });
const chosen = (path, protection = "normal", left = false) => ({ path, protection, left });

test("the form starts from the stored state; a folder that left the key starts unticked", () => {
  const stored = key({ vaults: ["v1", "v2"], scopes: [
    scope({ memory: true, folders: [chosen("Tech"), chosen("Tech/Rust"), chosen("Family", "open", true), chosen("Private", "locked")], gone: 1, chosen: 5 }),
    { vaultId: "v2", mode: "all", memory: false, folders: null, gone: null, chosen: 3 },
  ] });
  assert.deepEqual(choicesOf(stored, FOLDERS), {
    v1: { mode: "only", memory: true, ticked: ["Private", "Tech"], chosen: 5 },
    v2: { mode: "all", memory: false, ticked: [], chosen: 3 },
  });
  assert.deepEqual(choicesOf(undefined, FOLDERS), {});
});

test("after a stale answer a tick stays only where the folder is as it was shown", () => {
  const now = { ...FOLDERS, items: FOLDERS.items.filter((i) => i.path !== "Recipes").map((i) => i.path === "Tech" ? { ...i, protection: "locked" } : i) };
  assert.deepEqual(keepTicks(["Tech", "Recipes", "Private", "عربي"], FOLDERS, now), ["Private", "عربي"]);
  assert.deepEqual(keepTicks(["Tech"], FOLDERS, null), []);
});

test("the sentence of a key", () => {
  assert.equal(actsPhrase(["search", "read_clips"]), "Read and search");
  assert.equal(actsPhrase(["read_clips", "search", "save_clips"]), "Read, search and save");
  assert.equal(actsPhrase(["save_clips", "manage_feeds", "read_clips", "search"]), "Read, search, save and manage feeds");
  assert.equal(actsPhrase(["manage_feeds"]), "Manage feeds");
  const text = (k, folders = FOLDERS) => { const r = reachOf(k, folders); return [reachText(r, "SKA"), reachNotes(r)]; };
  assert.deepEqual(text(key({ scopes: [scope({ folders: [chosen("Tech"), chosen("Private", "locked")] })] })),
    ["Read and search in Tech, Private", "Private is locked, so not reachable now"]);
  assert.deepEqual(text(key({ acts: ["read_clips", "search", "save_clips"], scopes: [scope({ mode: "all" })] })), ["Read, search and save in all folders", ""]);
  assert.deepEqual(text(key({ scopes: [scope({ mode: "all", memory: true })] })), ["Read and search in all folders", ""], "Memory is named only beside chosen folders");
  assert.deepEqual(text(key({ scopes: [scope({ memory: true, folders: [chosen("Tech"), chosen("Recipes"), chosen("عربي")] })] })), ["Read and search in Tech, Recipes, عربي and Memory", ""]);
  assert.deepEqual(text(key({ scopes: [scope({ folders: ["A", "B", "C", "D", "E"].map((p) => chosen(p)) })] })), ["Read and search in A, B and 3 more", ""]);
  assert.deepEqual(text(key({ scopes: [scope({ memory: true, folders: ["A", "B", "C", "D"].map((p) => chosen(p)) })] })), ["Read and search in A, B and 2 more, and Memory", ""]);
  assert.deepEqual(text(key({ scopes: [scope({ memory: true })] })), ["Read and search in Memory", ""]);
  assert.deepEqual(text(key({ scopes: [scope()] })), ["Reaches no folders in SKA", ""]);
  assert.deepEqual(text(key({ acts: ["search", "manage_feeds"], scopes: [scope()] })), ["Manage feeds. Reaches no folders in SKA", ""]);
  assert.deepEqual(text(key({ acts: ["manage_feeds"], scopes: [scope()] })), ["Manage feeds", ""]);
  assert.deepEqual(text(key({ vaults: ["v2"], scopes: [{ ...scope({ mode: "all" }), vaultId: "v2", folders: null, gone: null }] })), ["Reaches no folders in SKA", ""], "a key of another vault");
  assert.deepEqual(text(key({ scopes: [scope({ mode: "all" })] }), null), ["Reaches no folders in SKA", ""], "no vault is open");
  assert.deepEqual(text(key({ scopes: [scope({ folders: [chosen("Tech"), chosen("Family", "open", true), chosen("Private", "locked", true)] })] })),
    ["Read and search in Tech", "Family and Private are protected now, so they left this key."]);
  assert.deepEqual(text(key({ scopes: [scope({ memory: true, folders: [chosen("Private", "locked"), chosen("Diary", "locked"), chosen("Family", "open", true)] })] }), { ...FOLDERS, memory: "locked" }),
    ["Read and search in Private, Diary and Memory", "Private, Diary and Memory are locked, so not reachable now. Family is protected now, so it left this key."]);
  assert.deepEqual(text(key({ scopes: [scope({ folders: [chosen("Family", "open")] })] })), ["Read and search in Family", ""], "an unlocked protected folder is reachable");
});

// --- the mock answers the same contract ---

function start(switches = {}) {
  globalThis.window = {};
  const mock = installMock(globalThis.window, { clock: manualClock(), switches, switchMs: 0 });
  return mock;
}
const rejection = (promise) => promise.then(() => assert.fail("the call should have been rejected"), (error) => error);

test("mock: the open vault's folders with their protection, and keys from before keep all folders", async () => {
  start();
  const access = await call("agents_get", {});
  const personal = (await call("session_get", {})).vault.id;
  assert.equal(access.folders.vaultId, personal);
  assert.equal(access.folders.memory, "normal");
  const protection = Object.fromEntries(access.folders.items.map((i) => [i.path, i.protection]));
  assert.deepEqual([protection.Tech, protection.Recipes, protection.Private, protection.Family, protection["Engineering/Rust"], protection["عربي/تقنية"]],
    ["normal", "normal", "locked", "open", "normal", "normal"]);
  assert.ok(!access.folders.items.some((i) => i.path.includes("Memory")));
  const byId = Object.fromEntries(access.keys.map((k) => [k.id, k]));
  for (const id of ["key-vscode", "key-helper"]) for (const s of byId[id].scopes) assert.deepEqual([s.mode, s.memory, s.chosen], ["all", false, 0]);
  for (const k of access.keys) assert.deepEqual(k.scopes.map((s) => s.vaultId), k.vaults, "one scope per vault");
  assert.deepEqual(byId["key-claude"].scopes, [{ vaultId: personal, mode: "only", memory: false, chosen: 2, gone: 0,
    folders: [{ path: "Tech", protection: "normal", left: false }, { path: "Private", protection: "locked", left: false }] }]);
  const [here, there] = byId["key-reading"].scopes;
  assert.deepEqual(here, { vaultId: personal, mode: "only", memory: true, chosen: 3, gone: 1,
    folders: [{ path: "Recipes", protection: "normal", left: false }, { path: "Family", protection: "open", left: true }] });
  assert.deepEqual({ ...there, vaultId: "" }, { vaultId: "", mode: "only", memory: false, folders: null, gone: null, chosen: 2 });
});

test("mock: a locked vault gives no folders, and first run has no keys", async () => {
  start({ locked: true });
  const access = await call("agents_get", {});
  assert.equal(access.folders, null);
  assert.ok(access.keys.every((k) => k.scopes.every((s) => s.folders === null && s.gone === null)));
  start({ firstRun: true });
  assert.deepEqual(await call("agents_get", {}), { ...(await call("agents_get", {})), keys: [], folders: null });
});

test("mock: adding and changing keep the scopes; a vault without a scope reaches nothing", async () => {
  start();
  const vaults = await call("vaults_list", {});
  const personal = vaults.find((v) => v.name === "Personal").id, company = vaults.find((v) => v.name === "Company").id;
  const made = await call("agent_key_add", { name: "Tool", acts: ["search"], vaults: [personal, company],
    scopes: [{ vaultId: personal, mode: "only", memory: true, memoryProtection: "normal", folders: [{ path: "Tech", protection: "normal" }, { path: "Private", protection: "locked" }] }] });
  assert.match(made.secret, /^cfk_/);
  assert.deepEqual(made.key.scopes, [
    { vaultId: personal, mode: "only", memory: true, chosen: 2, gone: 0, folders: [{ path: "Tech", protection: "normal", left: false }, { path: "Private", protection: "locked", left: false }] },
    { vaultId: company, mode: "only", memory: false, chosen: 0, folders: null, gone: null },
  ]);
  const find = (access) => access.keys.find((k) => k.id === made.key.id);
  // Without `folders` the stored choice stays.
  let key = find(await call("agent_key_change", { id: made.key.id, scopes: [{ vaultId: personal, mode: "all", memory: false }, { vaultId: company, mode: "all", memory: false }] }));
  assert.deepEqual(key.scopes.map((s) => [s.mode, s.memory, s.chosen]), [["all", false, 2], ["all", false, 0]]);
  // Only acts: nothing else moves.
  key = find(await call("agent_key_change", { id: made.key.id, acts: ["read_clips"] }));
  assert.deepEqual([key.acts, key.scopes.map((s) => s.mode)], [["read_clips"], ["all", "all"]]);
  // A vault taken off loses its scope; one put on starts with nothing.
  key = find(await call("agent_key_change", { id: made.key.id, vaults: [personal] }));
  assert.deepEqual(key.scopes.map((s) => s.vaultId), [personal]);
  key = find(await call("agent_key_change", { id: made.key.id, vaults: [personal, company] }));
  assert.deepEqual(key.scopes[1], { vaultId: company, mode: "only", memory: false, chosen: 0, folders: null, gone: null });
  // Folders of a vault that is not open cannot be named.
  const refused = await rejection(call("agent_key_change", { id: made.key.id, scopes: [{ vaultId: company, mode: "only", memory: false, folders: [{ path: "Clients", protection: "normal" }] }] }));
  assert.equal(refused.code, "invalid_input");
  assert.equal((await rejection(call("agent_key_change", { id: "nope", acts: [] }))).code, "not_found");
});

test("mock: what the form showed must still hold, or the answer is stale and nothing is saved", async () => {
  const mock = start();
  const personal = (await call("session_get", {})).vault.id;
  const before = JSON.stringify((await call("agents_get", {})).keys);
  const data = mock.world.vaults.find((v) => v.id === personal).data;
  const tech = (protection) => ({ vaultId: personal, mode: "only", memory: false, folders: [{ path: "Tech", protection }] });
  for (const input of [
    { id: "key-claude", acts: ["save_clips"], scopes: [tech("locked")] },
    { id: "key-claude", acts: ["save_clips"], scopes: [{ ...tech("normal"), folders: [{ path: "Not there", protection: "normal" }] }] },
    { id: "key-claude", acts: ["save_clips"], scopes: [{ ...tech("normal"), memoryProtection: "locked" }] },
  ]) {
    assert.equal((await rejection(call("agent_key_change", input))).code, "stale");
    assert.equal(JSON.stringify((await call("agents_get", {})).keys), before, "nothing was saved");
  }
  assert.equal((await rejection(call("agent_key_add", { name: "New", acts: ["search"], vaults: [personal], scopes: [tech("open")] }))).code, "stale");
  assert.equal((await call("agents_get", {})).keys.length, 4, "no key was made");
  // A folder protected after it was chosen has left the key, until it is named again as it is now.
  data.protectedFolders.Tech = "open";
  const claude = async () => (await call("agents_get", {})).keys.find((k) => k.id === "key-claude");
  assert.deepEqual((await claude()).scopes[0].folders[0], { path: "Tech", protection: "open", left: true });
  assert.equal((await rejection(call("agent_key_change", { id: "key-claude", scopes: [tech("normal")] }))).code, "stale");
  await call("agent_key_change", { id: "key-claude", scopes: [tech("open")] });
  assert.deepEqual((await claude()).scopes[0], { vaultId: personal, mode: "only", memory: false, chosen: 1, gone: 0, folders: [{ path: "Tech", protection: "open", left: false }] });
  // Saving the folders drops the ones that are gone.
  const reading = async () => (await call("agents_get", {})).keys.find((k) => k.id === "key-reading");
  assert.equal((await reading()).scopes[0].gone, 1);
  await call("agent_key_change", { id: "key-reading", scopes: [{ vaultId: personal, mode: "only", memory: true, folders: [{ path: "Recipes", protection: "normal" }] }] });
  assert.deepEqual([(await reading()).scopes[0].gone, (await reading()).scopes[0].chosen, (await reading()).scopes[1].chosen], [0, 1, 2]);
});

// The AI key form and the key list (privacy round 1, screen 5) in the settings window, on the mock backend:
// which folders a key reaches, what is sent to agent_key_add and agent_key_change, and what each key's line says.
import assert from "node:assert/strict";
import { after, before, describe, it } from "node:test";
import { chromium } from "playwright-core";
import { serveMock } from "../test-pages/serve-mock.mjs";
import { twice } from "./twice.mjs";

const PROTECTED = "Protected. Works only while you have it unlocked.";
const REASON = "Choose at least one folder, Memory, or All folders.";
let served, browser;
before(async () => {
  served = await serveMock("agent-keys-ui");
  browser = await chromium.launch({ channel: "msedge", headless: true, args: ["--proxy-server=direct://"] });
  const warm = await browser.newPage();
  await warm.goto(`${served.base}/test-pages/settings.html?mock=`, { timeout: 120_000 });
  await warm.locator(".vaultsw").first().waitFor({ timeout: 120_000 });
  await warm.close();
}, { timeout: 240_000 });
after(async () => { await browser?.close(); await served?.close(); });

/** Opens Settings, AI agents on a fresh page with its own mock. `t.sent` lists what the form sent. */
const scenario = (name, fn) => it(name, { timeout: 180_000 }, () => twice(async () => {
  const context = await browser.newContext({ viewport: { width: 900, height: 1000 } });
  const page = await context.newPage();
  page.setDefaultTimeout(10_000);
  page.setDefaultNavigationTimeout(30_000);
  const errors = [];
  page.on("pageerror", (error) => errors.push(String(error)));
  try {
    await page.goto(`${served.base}/test-pages/settings.html?mock=`);
    await page.locator(".vaultsw").first().waitFor();
    await page.evaluate(() => {
      const tauri = window.__TAURI_INTERNALS__, real = tauri.invoke;
      window.sent = [];
      tauri.invoke = (cmd, args, ...rest) => {
        if (cmd === "agent_key_add" || cmd === "agent_key_change") window.sent.push([cmd, JSON.parse(JSON.stringify(args.request))]);
        return real.call(tauri, cmd, args, ...rest);
      };
    });
    const api = (cmd, request = {}) => page.evaluate(([c, r]) => window.__TAURI_INTERNALS__.invoke(c, { request: r }), [cmd, request]);
    const vaults = await api("vaults_list");
    const t = {
      page, api,
      personal: vaults.find((v) => v.name === "Personal").id, company: vaults.find((v) => v.name === "Company").id,
      sent: () => page.evaluate(() => window.sent),
      button: (label) => page.getByRole("button", { name: label, exact: true }),
      box: (label) => page.getByRole("dialog").getByRole("checkbox", { name: label, exact: true }),
      radio: (label, vault = "Personal") => page.getByRole("radiogroup", { name: "Folders in " + vault, exact: true }).getByRole("radio", { name: label, exact: true }),
      /** The label around a checkbox of the form: its words, its small text and its padlock. */
      label: (label) => page.getByRole("dialog").locator("label.pref-opt").filter({ has: page.getByRole("checkbox", { name: label, exact: true }) }),
      on: async (locator) => (await locator.getAttribute("aria-checked")) === "true",
      /** The words tied to a control with aria-describedby. */
      described: (locator) => locator.evaluate((el) => (el.getAttribute("aria-describedby") ?? "").split(" ").filter(Boolean)
        .map((id) => document.getElementById(id)?.textContent.replace(/\s+/g, " ").trim() ?? "?").join(" | ")),
      /** The lines of a key in the list: its sentence, then the muted ones. */
      lines: async (key) => (await page.locator(".pref-keyrow").filter({ has: page.locator("b", { hasText: new RegExp(`^${key}$`) }) })
        .locator(".grow > div").allInnerTexts()).map((text) => text.replace(/\s+/g, " ").trim()),
      /** Reads the list again, as opening the section does. */
      again: async () => {
        await page.locator(".pref-window nav button", { hasText: /^Browser$/ }).click();
        await page.locator(".pref-window nav button", { hasText: /^AI agents$/ }).click();
        await page.locator(".pref-keyrow").first().waitFor();
      },
    };
    await t.button("Settings").click();
    await page.locator(".pref-window nav button", { hasText: /^AI agents$/ }).click();
    await page.locator(".pref-keyrow").first().waitFor();
    await fn(t);
    assert.deepEqual(errors, []);
  } finally { await context.close(); }
}, name));

describe("AI keys by folder", { concurrency: 3 }, () => {
  scenario("a new key starts with the least access, and says why it cannot be made yet", async (t) => {
    const { page } = t;
    await t.button("New key").click();
    const form = page.getByRole("dialog", { name: "New key" });
    await form.waitFor();
    // Groups and their names.
    assert.deepEqual(await form.locator("fieldset > legend").allInnerTexts(), ["It may", "In these vaults", "In Personal"]);
    assert.deepEqual(await form.getByRole("group", { name: "It may" }).getByRole("checkbox").evaluateAll((all) => all.map((el) => el.getAttribute("aria-label"))),
      ["Read clips", "Search", "Save clips", "Manage feeds"]);
    assert.equal(await form.locator(".pref-two").evaluate((el) => getComputedStyle(el).gridTemplateColumns.split(" ").length), 2, "permissions in two columns");
    assert.equal(await form.getByLabel("Name", { exact: true }).inputValue(), "");
    // Only these folders, nothing ticked, Memory off.
    assert.equal(await t.radio("Only these folders").isChecked(), true);
    assert.equal(await t.radio("All folders").isChecked(), false);
    assert.equal(await t.described(t.radio("All folders")), "Protected folders are left out.");
    assert.equal(await t.described(t.radio("Only these folders")), "Folders inside them are included.");
    const folders = form.getByRole("group", { name: "Folders of Personal", exact: true }).getByRole("checkbox");
    assert.equal(await folders.count(), 17);
    assert.deepEqual([...new Set(await folders.evaluateAll((all) => all.map((el) => el.getAttribute("aria-checked"))))], ["false"]);
    assert.equal(await t.on(t.box("Memory")), false);
    assert.equal(await t.described(t.box("Memory")), "Notes that AI tools keep for later, in Clips/Memory. Every key with this shares them.");
    assert.ok(await form.getByText("Existing keys keep all normal folders. A folder you protect later leaves every key until you add it.").isVisible());
    // Protected folders: a padlock that says nothing, and the words that do.
    for (const name of ["Private", "Family"]) {
      assert.equal(await t.described(t.box(name)), PROTECTED);
      assert.equal(await t.label(name).locator("> svg[aria-hidden=true]").count(), 1, name + " has a padlock");
    }
    assert.equal(await t.described(t.box("Tech")), "");
    assert.equal(await t.label("Tech").locator("> svg").count(), 0);
    // Not ready: no name and no permission, then a clip permission with nothing to reach.
    const create = form.getByRole("button", { name: "Create key", exact: true });
    assert.equal(await create.isDisabled(), true);
    assert.equal(await form.getByText(REASON).count(), 0, "no reason about folders before a clip permission is ticked");
    await form.getByLabel("Name", { exact: true }).fill("Claude Code");
    await t.box("Read clips").click();
    assert.equal(await create.isDisabled(), true);
    assert.ok(await form.getByRole("status").filter({ hasText: REASON }).isVisible());
    assert.equal(await t.described(create), REASON);
    // Each of the three ways out.
    await t.box("Memory").click();
    assert.equal(await create.isDisabled(), false);
    assert.equal(await form.getByText(REASON).count(), 0);
    await t.box("Memory").click();
    await t.radio("All folders").check();
    assert.equal(await create.isDisabled(), false);
    await t.radio("Only these folders").check();
    assert.equal(await create.isDisabled(), true);
    await t.box("Recipes").click();
    assert.equal(await create.isDisabled(), false);
    await t.box("Recipes").click();
    // Managing feeds needs no folder.
    await t.box("Read clips").click();
    await t.box("Manage feeds").click();
    assert.equal(await create.isDisabled(), false);
    assert.equal(await form.getByText(REASON).count(), 0);
    // The card that asks at the moment of reading was not wanted.
    const words = await page.locator("body").innerText();
    for (const gone of ["wants to read", "Allow until it locks", "Don't allow", "sent to its AI service"]) assert.ok(!words.includes(gone), gone);
  });

  scenario("ticking folders and Memory, switching modes, and exactly what a new key sends", async (t) => {
    const { page } = t;
    await t.button("New key").click();
    const form = page.getByRole("dialog", { name: "New key" });
    await form.getByLabel("Name", { exact: true }).fill("Claude Code 2");
    await t.box("Read clips").click();
    await t.box("Search").click();
    await t.box("Tech").click();
    await t.box("Private").click();
    assert.deepEqual([await t.on(t.box("Tech")), await t.on(t.box("Private")), await t.on(t.box("Recipes"))], [true, true, false]);
    // All folders hides the list; coming back shows the same ticks.
    await t.radio("All folders").check();
    assert.equal(await form.getByRole("group", { name: "Folders of Personal", exact: true }).count(), 0);
    assert.equal(await t.box("Memory").count(), 1, "Memory stays in both modes");
    await t.radio("Only these folders").check();
    assert.deepEqual([await t.on(t.box("Tech")), await t.on(t.box("Private"))], [true, true]);
    await t.box("Memory").click();
    await form.getByRole("button", { name: "Create key", exact: true }).click();
    await page.getByLabel("Agent key", { exact: true }).waitFor();
    assert.deepEqual(await t.sent(), [["agent_key_add", {
      name: "Claude Code 2", acts: ["read_clips", "search"], vaults: [t.personal],
      scopes: [{ vaultId: t.personal, mode: "only", memory: true, memoryProtection: "normal",
        folders: [{ path: "Private", protection: "locked" }, { path: "Tech", protection: "normal" }] }],
    }]]);
    await t.button("Done").click();
    assert.deepEqual(await t.lines("Claude Code 2"), ["Read and search in Private, Tech and Memory", "Private is locked, so not reachable now"]);

    // All folders names no folder.
    await t.button("New key").click();
    await form.getByLabel("Name", { exact: true }).fill("Everything");
    await t.box("Save clips").click();
    await t.box("Inbox").click();
    await t.radio("All folders").check();
    await form.getByRole("button", { name: "Create key", exact: true }).click();
    await page.getByLabel("Agent key", { exact: true }).waitFor();
    assert.deepEqual((await t.sent())[1], ["agent_key_add", {
      name: "Everything", acts: ["save_clips"], vaults: [t.personal],
      scopes: [{ vaultId: t.personal, mode: "all", memory: false, memoryProtection: "normal", folders: [] }],
    }]);
    await t.button("Done").click();
    assert.deepEqual((await t.lines("Everything")).slice(0, 1), ["Save in all folders"]);
  });

  scenario("a ticked folder includes the folders inside it", async (t) => {
    const { page } = t;
    await t.button("New key").click();
    const form = page.getByRole("dialog", { name: "New key" });
    await form.getByLabel("Name", { exact: true }).fill("Nested");
    await t.box("Search").click();
    const child = t.box("Engineering/Rust");
    // The child shows its own name, indented under its parent.
    const label = t.label("Engineering/Rust");
    assert.equal(await label.locator("bdi").first().innerText(), "Rust");
    assert.ok(await label.evaluate((el) => parseFloat(getComputedStyle(el).paddingInlineStart)) > 0);
    await child.click();
    assert.equal(await t.on(child), true);
    await t.box("Engineering").click();
    for (const name of ["Engineering/Rust", "Engineering/Databases", "Engineering/Local-first"]) {
      assert.deepEqual([await t.on(t.box(name)), await t.box(name).isDisabled(), await t.described(t.box(name))], [true, true, "Included with Engineering."], name);
    }
    assert.equal(await t.box("Design/Interfaces").isDisabled(), false);
    // Taking the parent off leaves the children free and unticked.
    await t.box("Engineering").click();
    assert.deepEqual([await t.on(child), await child.isDisabled(), await t.described(child)], [false, false, ""]);
    await t.box("Engineering").click();
    await t.box("Design/Typography").click();
    await form.getByRole("button", { name: "Create key", exact: true }).click();
    await page.getByLabel("Agent key", { exact: true }).waitFor();
    assert.deepEqual((await t.sent())[0][1].scopes[0].folders, [{ path: "Design/Typography", protection: "normal" }, { path: "Engineering", protection: "normal" }]);
  });

  scenario("editing shows what is stored: a folder that left, one that is gone, another vault; and exactly what is sent", async (t) => {
    const { page } = t;
    await t.button("Edit Reading assistant").click();
    const form = page.getByRole("dialog", { name: "Edit key" });
    await form.waitFor();
    assert.equal(await form.getByLabel("Name", { exact: true }).inputValue(), "Reading assistant");
    assert.equal(await form.getByLabel("Name", { exact: true }).getAttribute("readonly"), "");
    assert.deepEqual(await form.locator("fieldset > legend").allInnerTexts(), ["It may", "In these vaults", "In Personal", "In Company"]);
    assert.equal(await t.radio("Only these folders").isChecked(), true);
    const ticked = await form.getByRole("group", { name: "Folders of Personal", exact: true }).locator('[role=checkbox][aria-checked=true]').evaluateAll((all) => all.map((el) => el.getAttribute("aria-label")));
    assert.deepEqual(ticked, ["Recipes"]);
    assert.equal(await t.on(t.box("Memory")), true);
    // Family was protected after it was chosen.
    assert.equal(await t.on(t.box("Family")), false);
    assert.equal(await t.described(t.box("Family")), "Protected after you chose it. Tick it to add it again.");
    assert.ok(await form.getByText("1 folder this key named no longer exists.", { exact: true }).isVisible());
    // Company is not open: its radios only, and where to choose its folders.
    assert.equal(await t.radio("Only these folders", "Company").isChecked(), true);
    assert.equal(await form.getByRole("group", { name: "Folders of Company", exact: true }).count(), 0);
    assert.equal(await form.getByRole("checkbox", { name: "Memory", exact: true }).count(), 1, "Memory only for the open vault");
    assert.equal(await t.described(t.radio("Only these folders", "Company")), "Folders inside them are included. | Open Company to choose its folders. 2 folders are already chosen.");
    assert.equal(await form.getByRole("checkbox", { name: /Clients|Standards/ }).count(), 0, "no folder name of a vault that is not open");
    // Add Family again and save.
    await t.box("Family").click();
    assert.equal(await t.described(t.box("Family")), PROTECTED);
    await form.getByRole("button", { name: "Save changes", exact: true }).click();
    await form.waitFor({ state: "detached" });
    assert.deepEqual(await t.sent(), [["agent_key_change", {
      id: "key-reading", acts: ["read_clips", "search", "save_clips"], vaults: [t.personal, t.company],
      scopes: [
        { vaultId: t.personal, mode: "only", memory: true, memoryProtection: "normal", folders: [{ path: "Family", protection: "open" }, { path: "Recipes", protection: "normal" }] },
        { vaultId: t.company, mode: "only", memory: false },
      ],
    }]]);
    assert.deepEqual(await t.lines("Reading assistant"), ["Read, search and save in Family, Recipes and Memory", "••••c3e8 · Last used " + await page.evaluate(async () =>
      new Date((await window.__TAURI_INTERNALS__.invoke("agents_get", { request: {} })).keys.find((k) => k.id === "key-reading").lastUsedAt * 1000).toLocaleDateString()), "Vaults: Personal, Company"]);
    const stored = (await t.api("agents_get")).keys.find((k) => k.id === "key-reading").scopes;
    assert.deepEqual([stored[0].gone, stored[0].chosen, stored[1].chosen], [0, 2, 2], "the folder that was gone is dropped, the other vault keeps its choice");
  });

  scenario("another vault on a new key: radios only, never its folders", async (t) => {
    const { page } = t;
    await t.button("New key").click();
    const form = page.getByRole("dialog", { name: "New key" });
    await form.getByLabel("Name", { exact: true }).fill("Two vaults");
    await t.box("Read clips").click();
    assert.equal(await form.getByRole("radiogroup").count(), 1);
    await t.box("Company").click();
    assert.equal(await t.radio("Only these folders", "Company").isChecked(), true);
    assert.equal(await t.described(t.radio("Only these folders", "Company")), "Folders inside them are included. | Open Company to choose its folders.");
    const create = form.getByRole("button", { name: "Create key", exact: true });
    assert.equal(await create.isDisabled(), true, "nothing reached in either vault");
    assert.ok(await form.getByText(REASON).isVisible());
    await t.radio("All folders", "Company").check();
    assert.equal(await form.getByText("Open Company to choose its folders.").count(), 0);
    assert.equal(await create.isDisabled(), false);
    await create.click();
    await page.getByLabel("Agent key", { exact: true }).waitFor();
    assert.deepEqual(await t.sent(), [["agent_key_add", {
      name: "Two vaults", acts: ["read_clips"], vaults: [t.personal, t.company],
      scopes: [{ vaultId: t.personal, mode: "only", memory: false, memoryProtection: "normal", folders: [] }, { vaultId: t.company, mode: "all", memory: false }],
    }]]);
    await t.button("Done").click();
    assert.deepEqual(await t.lines("Two vaults"), ["Reaches no folders in Personal", "••••" + (await t.api("agents_get")).keys.at(-1).hint + " · Last used never", "Vaults: Personal, Company"]);
  });

  scenario("a folder that changed while the form was open: the problem is shown, nothing is saved, the form shows it as it is", async (t) => {
    const { page } = t;
    await t.button("Edit Claude Code").click();
    const form = page.getByRole("dialog", { name: "Edit key" });
    assert.deepEqual([await t.on(t.box("Tech")), await t.on(t.box("Private")), await t.described(t.box("Tech"))], [true, true, ""]);
    await t.box("Recipes").click();
    // Somewhere else, Tech becomes a protected folder.
    await page.evaluate((id) => { window.__CF_MOCK__.world.vaults.find((v) => v.id === id).data.protectedFolders.Tech = "locked"; }, t.personal);
    await form.getByRole("button", { name: "Save changes", exact: true }).click();
    const alert = form.getByRole("alert");
    await alert.waitFor();
    assert.equal(await alert.innerText(), "A folder changed while this was open. Look at your choice again.");
    assert.equal((await t.sent())[0][1].scopes[0].folders.find((f) => f.path === "Tech").protection, "normal", "the form sent what it showed");
    const stored = async () => (await t.api("agents_get")).keys.find((k) => k.id === "key-claude").scopes[0].folders;
    assert.deepEqual(await stored(), [{ path: "Tech", protection: "locked", left: true }, { path: "Private", protection: "locked", left: false }], "nothing was saved");
    // The form is read again: Tech is protected now and lost its tick, the other ticks stay.
    assert.deepEqual([await t.on(t.box("Tech")), await t.on(t.box("Private")), await t.on(t.box("Recipes"))], [false, true, true]);
    assert.equal(await t.described(t.box("Tech")), "Protected after you chose it. Tick it to add it again.");
    await t.box("Tech").click();
    await form.getByRole("button", { name: "Save changes", exact: true }).click();
    await form.waitFor({ state: "detached" });
    assert.deepEqual(await stored(), [{ path: "Private", protection: "locked", left: false }, { path: "Recipes", protection: "normal", left: false }, { path: "Tech", protection: "locked", left: false }]);
    assert.deepEqual(await t.lines("Claude Code"), ["Read and search in Private, Recipes, Tech", "Private and Tech are locked, so not reachable now"]);
  });

  scenario("the list says what each key reaches in the open vault", async (t) => {
    const { page, api, personal } = t;
    const used = async (id) => { const k = (await api("agents_get")).keys.find((key) => key.id === id); return "••••" + k.hint + " · Last used " + (k.lastUsedAt ? await page.evaluate((s) => new Date(s * 1000).toLocaleDateString(), k.lastUsedAt) : "never"); };
    assert.deepEqual(await t.lines("VS Code on this PC"), ["Read and search in all folders", await used("key-vscode")]);
    assert.deepEqual(await t.lines("Notes helper"), ["Read, search and save in all folders", "••••b71e · Last used never", "Vaults: Personal, Company"]);
    assert.deepEqual(await t.lines("Claude Code"), ["Read and search in Tech, Private", "Private is locked, so not reachable now"]);
    assert.deepEqual(await t.lines("Reading assistant"), ["Read, search and save in Recipes and Memory", "Family is protected now, so it left this key.", "Vaults: Personal, Company"]);
    const row = page.locator(".pref-keyrow").filter({ hasText: "Claude Code" });
    assert.equal(await row.locator(".pref-reach").evaluate((el) => getComputedStyle(el).color === getComputedStyle(el.nextElementSibling).color), false, "the second line is muted");
    assert.equal(await row.locator("svg[aria-hidden=true]").count(), 1);
    assert.equal(await row.getByRole("button", { name: "Edit Claude Code", exact: true }).innerText(), "Edit");
    assert.equal(await row.getByRole("button", { name: "Revoke Claude Code", exact: true }).count(), 1);
    // More shapes, made through the contract.
    const only = (folders, memory = false) => [{ vaultId: personal, mode: "only", memory, folders: folders.map((path) => ({ path, protection: "normal" })) }];
    const add = (name, acts, scopes) => api("agent_key_add", { name, acts, vaults: [personal], scopes });
    await add("Many", ["search"], only(["Design", "Engineering", "Inbox", "Recipes", "Tech"]));
    await add("Many and notes", ["search"], only(["Design", "Engineering", "Inbox", "Recipes"], true));
    await add("Notes only", ["read_clips"], only([], true));
    await add("Nothing", ["read_clips", "manage_feeds"], only([]));
    await add("Feeds", ["manage_feeds"], only([]));
    await add("عربي ومختلط", ["read_clips", "search", "save_clips", "manage_feeds"], only(["عربي/تقنية", "Tech"]));
    await t.again();
    assert.deepEqual((await t.lines("Many"))[0], "Search in Design, Engineering and 3 more");
    assert.deepEqual((await t.lines("Many and notes"))[0], "Search in Design, Engineering and 2 more, and Memory");
    assert.deepEqual((await t.lines("Notes only"))[0], "Read in Memory");
    assert.deepEqual((await t.lines("Nothing"))[0], "Manage feeds. Reaches no folders in Personal");
    assert.deepEqual((await t.lines("Feeds"))[0], "Manage feeds");
    assert.deepEqual((await t.lines("عربي ومختلط"))[0], "Read, search, save and manage feeds in عربي/تقنية, Tech");
    // Names keep their own direction.
    const arabic = page.locator(".pref-keyrow").filter({ hasText: "عربي ومختلط" });
    assert.deepEqual(await arabic.locator(".pref-reach bdi").allInnerTexts(), ["عربي/تقنية", "Tech"]);
    assert.equal(await arabic.locator("b[dir=auto]").count(), 1);
    assert.deepEqual(await page.locator(".pref-keyrow").filter({ hasText: "Claude Code" }).locator(".muted bdi").allInnerTexts(), ["Private"]);
    assert.equal(await page.evaluate(() => document.documentElement.scrollWidth <= window.innerWidth), true, "nothing wider than the window");
  });

  scenario("names in their own direction, and the keyboard", async (t) => {
    const { page } = t;
    await t.button("New key").click();
    const form = page.getByRole("dialog", { name: "New key" });
    const focused = () => page.evaluate(() => document.activeElement.getAttribute("aria-label") ?? document.activeElement.labels?.[0]?.textContent ?? document.activeElement.tagName);
    assert.equal(await focused(), "Name", "the form opens on its first field");
    // Arabic folders: the checkbox is named by its path and shows its own name in a bdi.
    assert.equal(await t.label("عربي").locator("bdi").first().innerText(), "عربي");
    assert.equal(await t.label("عربي/تقنية").locator("bdi").first().innerText(), "تقنية");
    assert.equal(await form.locator("fieldset legend bdi", { hasText: "Personal" }).count(), 1);
    await t.box("عربي").click();
    assert.equal(await t.described(t.box("عربي/تقنية")), "Included with عربي.");
    assert.equal(await t.label("عربي/تقنية").locator("small bdi").innerText(), "عربي");
    await t.box("عربي").click();
    // Every control has a name.
    const unnamed = await form.locator("input, button, [role=checkbox], [role=radio]").evaluateAll((all) => all.filter((el) =>
      !(el.getAttribute("aria-label") || el.labels?.length || el.textContent.trim())).length);
    assert.equal(unnamed, 0);
    // Keyboard: the name first, then the permissions; Space ticks; arrows move between the two radios.
    await form.getByLabel("Name", { exact: true }).focus();
    await page.keyboard.type("Keys only");
    const order = [];
    for (let i = 0; i < 9; i++) { await page.keyboard.press("Tab"); order.push(await focused()); }
    assert.deepEqual(order, ["Read clips", "Search", "Save clips", "Manage feeds", "Personal", "Company", "Archive", "Only these folders", "Design"]);
    await page.keyboard.press("Space");
    assert.equal(await t.on(t.box("Design")), true);
    await page.keyboard.press("Shift+Tab");
    assert.equal(await focused(), "Only these folders");
    assert.ok(await page.evaluate(() => getComputedStyle(document.activeElement).outlineStyle !== "none"), "the focused radio shows it");
    await page.keyboard.press("ArrowUp");
    assert.equal(await t.radio("All folders").isChecked(), true);
    assert.equal(await focused(), "All folders");
    await page.keyboard.press("ArrowDown");
    assert.equal(await t.radio("Only these folders").isChecked(), true);
    assert.equal(await t.on(t.box("Design")), true, "the ticks come back with the list");
    // Escape closes without sending anything.
    await page.keyboard.press("Escape");
    await form.waitFor({ state: "detached" });
    assert.deepEqual(await t.sent(), []);
  });
});

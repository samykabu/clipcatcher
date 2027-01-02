/**
 * The extension's settings page, opened in a browser tab. It has two views:
 * the settings, and what the toolbar icon tells (#toolbar).
 */
import type { VaultList, WorkerReply } from "./background.js";
import type { VaultInfo } from "./bridge.js";
import { allowed as detectAllowed, ORIGINS, turnOff, turnOn } from "./feed-badge.js";
import { appTitle, feedTitle, PLAIN_TITLE } from "./icon.js";
import {
  applyStoredTheme, applyTheme, DEFAULTS, MAX_RULES, normalSite, readSettings, writeSettings, type Settings,
} from "./settings.js";
import { bdi, button, DOWNLOAD, el, icon, webLink, WEBSITE } from "./ui.js";

type Child = Node | string | false | undefined;
type Look = "idle" | "feed" | "saved" | "locked" | "off";

applyStoredTheme();

const page = document.querySelector<HTMLElement>("#page")!;
const live = document.querySelector<HTMLElement>("#live")!;

let settings: Settings = DEFAULTS;
/** What the last test of the connection found. */
let link: { state: "unknown" | "asking" | "ok" | "off"; version?: string; ms?: number; kind?: string } = { state: "unknown" };
let listed: VaultInfo[] = [];
let repair = false;
/** The explanation before the browser's own question is on screen. */
let explaining = false;
let detectNote = "";
let ruleError = "";
let pinned: boolean | undefined;
let shortcut: string | undefined;
let look: Look = "idle";

function say(text: string): void {
  live.textContent = "";
  setTimeout(() => { live.textContent = text; }, 30);
}

async function ask<T>(kind: string): Promise<WorkerReply & { result?: T }> {
  try {
    return await chrome.runtime.sendMessage({ kind }) ?? { ok: false, error: { kind: "worker", message: "The extension did not answer." } };
  } catch {
    return { ok: false, error: { kind: "worker", message: "The extension did not answer." } };
  }
}

async function change(next: Partial<Settings>, spoken?: string): Promise<void> {
  settings = await writeSettings(next);
  applyTheme(settings.theme);
  render();
  if (spoken) say(spoken);
}

// --- Connection ------------------------------------------------------------

async function test(): Promise<void> {
  link = { state: "asking" };
  render();
  const began = performance.now();
  const reply = await ask<VaultList>("vaults");
  const list = reply.ok ? reply.result : undefined;
  if (list?.connected) {
    link = { state: "ok", version: list.version, ms: Math.max(1, Math.round(performance.now() - began)) };
    listed = list.vaults;
    settings = await readSettings();
  } else {
    link = { state: "off", kind: reply.error?.kind ?? "hub_unavailable" };
  }
  render();
  say(link.state === "ok" ? `The app answered in ${link.ms} milliseconds.` : "No answer from the app.");
}

const linkTrouble: Record<string, [string, string]> = {
  host_missing: ["ClipCatcher is not installed on this computer", "Download the app, install it and open it once. Then test the connection."],
  version_mismatch: ["The app and this extension are different versions", "Update both, then test again."],
  vault_unavailable: ["ClipCatcher is running, but its notes folder is not available", "Open the app and choose a folder, then test again."],
};

function connection(): HTMLElement {
  const ok = link.state === "ok";
  const [heading, text] = ok
    ? [`Connected to ClipCatcher ${link.version} on this computer`, "The extension hands each page to the app, and the app writes it into your vault. There is no account and nothing in between."]
    : link.state === "off" ? linkTrouble[link.kind ?? ""] ?? ["The ClipCatcher app is not answering", "Open ClipCatcher, then test again. Pages you keep meanwhile wait in the browser."]
      : ["Connection to the app", link.state === "asking" ? "Asking the app…" : "Not tested yet."];
  return section("conn", "Connection to the app on this computer",
    "Where your clips go: to the ClipCatcher app on this computer, and from there into a vault folder.",
    el("div", { class: `x-note${link.state === "off" ? " warn" : ""}` }, icon(ok ? "check" : link.state === "off" ? "offline" : "pc", 16),
      el("div", { class: "grow" }, el("b", { id: "conn-state" }, heading), el("div", {}, text),
        ok && el("div", { class: "okline", role: "status" }, icon("check", 14), `The app answered in ${link.ms} ms.`)),
      link.state === "off" && link.kind === "host_missing" && webLink("get-app", "btn pri", DOWNLOAD, "Download ClipCatcher"),
      button("test", "btn", () => void test(), ["Test connection"], { disabled: link.state === "asking" }),
      button("repair", "btn", () => { repair = !repair; render(); }, [repair ? "Hide repair steps" : "Show repair steps"], { "aria-expanded": String(repair), "aria-controls": "repair-steps" })),
    repair && el("div", { id: "repair-steps", class: "panel" }, el("b", {}, "To repair the connection"),
      el("ol", { class: "steps" },
        el("li", {}, "If ClipCatcher is not on this computer, ", webLink("repair-get", "link", DOWNLOAD, "download it", 12), " and install it. The page shows the steps for Windows, macOS and Linux."),
        el("li", {}, "Open ClipCatcher on this computer. Look for it in the Start menu."),
        el("li", {}, "If it is open and still does not answer, close the browser completely and open it again."),
        el("li", {}, "If that does not help, install ClipCatcher again. The installer connects the app to this browser."),
        el("li", {}, "Come back here and press Test connection.")),
      el("p", { class: "muted" }, "The extension cannot change the app's side by itself, so these steps are yours to do.")));
}

// --- Vaults and rules ------------------------------------------------------

function vaultSection(): HTMLElement {
  const count = settings.vaults.filter((vault) => vault.allowed).length;
  return section("vaults", "Vaults this browser may save to",
    "Vaults are made in the app. Here you choose which ones the clip window offers, and which one it starts on.",
    settings.vaults.length === 0 && el("p", { class: "muted" }, "No vault is known yet. Open ClipCatcher, then press Test connection."),
    ...settings.vaults.map((vault, i) => {
      const now = listed.find((entry) => entry.id === vault.id);
      const isDefault = settings.defaultVault === vault.id;
      return el("div", { class: "srow slim" },
        el("div", { class: "st" }, el("b", {}, bdi(vault.name)),
          el("span", {}, [
            now && !now.available ? "Its folder cannot be reached now, so nothing can be saved to it."
              : !vault.encrypted ? "Not encrypted" : now?.locked ? "Encrypted, locked now. Clips wait until you unlock." : "Encrypted",
            now && now.waiting > 0 && (now.waiting === 1 ? "1 clip waits to be filed." : `${now.waiting} clips wait to be filed.`),
          ].filter(Boolean).join(" "))),
        el("div", { class: "sc" },
          button(`default-${i}`, isDefault ? "btn sm on" : "btn sm", () => void change({ defaultVault: vault.id }, `The clip window now starts on ${vault.name}.`),
            isDefault ? [icon("check", 12), "Default"] : ["Make default"], { "aria-pressed": String(isDefault), disabled: !vault.allowed }),
          toggle(`allow-${i}`, vault.allowed, `Allow saving to ${vault.name}`, () => {
            if (vault.allowed && count < 2) return say("The browser needs at least one vault to save to.");
            const vaults = settings.vaults.map((entry) => entry.id === vault.id ? { ...entry, allowed: !entry.allowed } : entry);
            const defaultVault = vaults.find((entry) => entry.id === settings.defaultVault && entry.allowed)?.id ?? vaults.find((entry) => entry.allowed)!.id;
            void change({ vaults, defaultVault });
          }, vault.allowed && count < 2)));
    }));
}

function vaultSelect(id: string, chosen: string, name: string, use: (vault: string) => void): HTMLElement {
  const known = settings.vaults.some((vault) => vault.id === chosen);
  const box = el("select", { id, class: "input", "aria-label": name, change: (event: Event) => use((event.target as HTMLSelectElement).value) },
    !known && el("option", { value: chosen }, "(a vault that is gone)"),
    ...settings.vaults.map((vault) => el("option", { value: vault.id }, vault.name)));
  box.value = chosen;
  return box;
}

function addRule(): void {
  const field = document.querySelector<HTMLInputElement>("#rule-site")!;
  const site = normalSite(field.value);
  const vault = document.querySelector<HTMLSelectElement>("#rule-vault")?.value;
  ruleError = !site ? "Type a site such as site.example or *.site.example."
    : !vault ? "There is no vault to send pages to yet."
      : settings.rules.some((rule) => rule.site === site) ? "There is already a rule for that site."
        : settings.rules.length >= MAX_RULES ? `There can be ${MAX_RULES} rules.` : "";
  if (ruleError || !site || !vault) {
    render();
    document.querySelector<HTMLElement>("#rule-site")?.focus();
    return say(ruleError);
  }
  void change({ rules: [...settings.rules, { site, vault }] }, `Added a rule for ${site}.`).then(() => document.querySelector<HTMLElement>("#rule-site")?.focus());
}

function ruleSection(): HTMLElement {
  const firstOther = settings.vaults.find((vault) => vault.allowed && vault.id !== settings.defaultVault) ?? settings.vaults[0];
  return section("rules", "Rules by site",
    "Optional. When a page matches, the clip window starts on that vault and says so. Every other page uses the default.",
    settings.rules.length > 0 && el("table", { class: "ktbl rules" },
      el("thead", {}, el("tr", {}, el("th", { scope: "col" }, "Pages on"), el("th", { scope: "col" }, "go to"), el("th", {}, el("span", { class: "unseen" }, "Remove")))),
      el("tbody", {}, ...settings.rules.map((rule, i) => el("tr", {},
        el("td", { class: "mono" }, el("bdi", { dir: "ltr" }, rule.site)),
        el("td", {}, vaultSelect(`rule-vault-${i}`, rule.vault, `Vault for pages on ${rule.site}`, (vault) =>
          void change({ rules: settings.rules.map((entry, at) => at === i ? { ...entry, vault } : entry) }))),
        el("td", {}, button(`rule-remove-${i}`, "btn sm quiet", () => void change({ rules: settings.rules.filter((_, at) => at !== i) }, `Removed the rule for ${rule.site}.`),
          ["Remove"], { "aria-label": `Remove the rule for ${rule.site}` })))))),
    el("form", { class: "row addrule", submit: (event: Event) => { event.preventDefault(); addRule(); } },
      el("input", { id: "rule-site", class: "input grow mono", dir: "ltr", placeholder: "site.example or *.site.example", "aria-label": "Site for a new rule", autocomplete: "off",
        maxlength: 253, "aria-invalid": ruleError ? "true" : undefined, "aria-describedby": "rule-error" }),
      settings.vaults.length > 0 && vaultSelect("rule-vault", firstOther!.id, "Vault for the new rule", () => undefined),
      el("button", { id: "rule-add", type: "submit", class: "btn", disabled: settings.vaults.length === 0 }, "Add rule")),
    el("p", { id: "rule-error", class: "error", role: "alert" }, ruleError),
    el("div", { class: "perm" }, icon("eye", 14), el("span", {}, "Vault names and these rules are kept readable in this browser profile. Anyone who can open the profile can see them. Nothing from inside a vault is kept here.")));
}

// --- Feed detection --------------------------------------------------------

async function allowDetection(): Promise<void> {
  // The browser only asks when the question comes straight from this click.
  let granted = false;
  try {
    granted = await chrome.permissions.request({ origins: ORIGINS });
  } catch {
    granted = false;
  }
  explaining = false;
  if (granted && await turnOn()) {
    settings = await readSettings();
    detectNote = "Feed detection is on. ClipCatcher only looks for feed links.";
  } else {
    detectNote = "The browser did not allow it, so nothing changed. The clip window still checks the page you open it on.";
  }
  render();
  say(detectNote);
  document.querySelector<HTMLElement>("#detect")?.focus();
}

function detection(): Child[] {
  return [
    el("div", { class: "srow slim" },
      el("div", { class: "st" }, el("b", {}, "Find feeds on pages by itself"),
        el("span", { id: "detect-state" }, settings.detect ? "On. The icon shows a number when a page offers a feed." : "Off. Without it, the clip window still checks the page you open it on.")),
      el("div", { class: "sc" }, toggle("detect", settings.detect, "Find feeds on pages by itself", () => {
        detectNote = "";
        if (settings.detect) {
          void turnOff().then(async () => {
            settings = await readSettings();
            detectNote = "Feed detection is off. The browser permission was given back.";
            render();
            say(detectNote);
          });
        } else {
          explaining = !explaining;
          render();
          document.querySelector<HTMLElement>("#detect-go")?.focus();
        }
      }))),
    explaining && el("div", { id: "detect-ask", class: "x-note", role: "group", "aria-label": "Before the browser asks" }, icon("info", 16), el("div", { class: "grow" },
      el("b", {}, "The browser will ask in its own words"),
      el("div", {}, "To do this, ClipCatcher must look at each page you open. It checks only for feed links, on this computer. It doesn't keep or send the addresses. ",
        "The browser will describe this more broadly: it will speak of reading and changing your data on all websites, because browsers have only that one sentence for it."),
      el("div", { class: "row gapt" },
        button("detect-go", "btn sm pri", () => void allowDetection(), ["Continue to the browser's question"]),
        button("detect-no", "btn sm", () => { explaining = false; render(); document.querySelector<HTMLElement>("#detect")?.focus(); }, ["Not now"])))),
    detectNote !== "" && el("p", { class: "okline", role: "status" }, icon("info", 14), detectNote),
  ];
}

// --- Parts -----------------------------------------------------------------

function section(id: string, heading: string, sub: string | undefined, ...children: Child[]): HTMLElement {
  return el("section", { class: "ext-sec", "aria-labelledby": `sec-${id}` }, el("h2", { id: `sec-${id}` }, heading), sub !== undefined && el("p", { class: "muted" }, sub), ...children);
}

function toggle(id: string, on: boolean, name: string, flip: () => void, fixed = false): HTMLElement {
  return button(id, "sw", flip, [], { role: "switch", "aria-checked": String(on), "aria-label": name, "aria-disabled": fixed ? "true" : undefined });
}

function choice<T extends string>(key: keyof Settings, name: string, options: [T, string][]): HTMLElement {
  return el("div", { class: "seg", role: "group", "aria-label": name }, ...options.map(([value, text]) =>
    button(`${key}-${value}`, "", () => void change({ [key]: value } as Partial<Settings>, `${name}: ${text}`), [text], { "aria-pressed": String(settings[key] === value) })));
}

function setting(heading: string, text: string | undefined, control: HTMLElement): HTMLElement {
  return el("div", { class: "srow slim" }, el("div", { class: "st" }, el("b", {}, heading), text !== undefined && el("span", {}, text)), el("div", { class: "sc" }, control));
}

function head(sub: string, other: HTMLElement): HTMLElement {
  return el("header", { class: "ext-h" }, el("div", { class: "brand" }, el("img", { src: "icons/mark-small.svg", width: 24, height: 24, alt: "" }), "ClipCatcher"),
    el("span", { class: "muted" }, sub), el("span", { class: "grow" }), webLink("website", "btn sm", WEBSITE, "ClipCatcher website", 12), other);
}

function settingsView(): HTMLElement[] {
  return [
    head("Extension settings", el("a", { id: "to-toolbar", class: "btn sm", href: "#toolbar" }, "What the toolbar icon tells you")),
    el("h1", { class: "unseen" }, "ClipCatcher extension settings"),
    connection(),
    vaultSection(),
    ruleSection(),
    section("folder", "Folder", undefined,
      setting("Start in the folder I used last", "Per vault. Off: always start in that vault's Clips folder.",
        toggle("lastFolder", settings.lastFolder, "Start in the folder I used last", () => void change({ lastFolder: !settings.lastFolder })))),
    section("win", "Clip window", undefined,
      setting("Properties", "Whether the properties start open or closed.", choice("props", "Properties", [["open", "Open"], ["closed", "Closed"], ["left", "As I left them"]])),
      setting("Preview starts as", "You can switch in the window at any time.", choice("view", "Preview starts as", [["rendered", "Rendered"], ["markdown", "Markdown"]])),
      setting("What to save", "Used until you choose something else in the window. Article takes your selection when there is one.",
        choice("what", "What to save", [["article", "Article"], ["page", "Page"], ["selection", "Selection"]]))),
    section("feeds", "Feed detection", undefined, ...detection()),
    section("pin", "Toolbar icon", undefined,
      el("div", { class: "x-note" }, icon("pin", 16), el("div", { class: "grow" },
        el("b", { id: "pin-state" }, pinned ? "ClipCatcher is pinned" : "Pin ClipCatcher"),
        el("div", {}, "The icon's small marks (a feed, saved, locked, app not running) are only seen while it is pinned. ",
          pinned ? "It is pinned in this browser now." : "Open the puzzle-piece menu in the browser and choose the pin beside ClipCatcher.")),
        el("a", { class: "btn", href: "#toolbar" }, "See the marks"))),
    section("keys", "Shortcuts", "The browser keeps extension shortcuts on its own page.",
      el("table", { class: "ktbl" }, el("tbody", {},
        el("tr", {}, el("th", { scope: "row" }, "Open the clip window"), el("td", {}, shortcut ? el("kbd", {}, shortcut) : el("span", { class: "muted" }, "Not set"))),
        el("tr", {}, el("th", { scope: "row" }, "Save, inside the clip window"), el("td", {}, el("kbd", {}, "Alt+S"))),
        el("tr", {}, el("th", { scope: "row" }, "Leave the folder list or the feeds, inside the clip window"), el("td", {}, el("kbd", {}, "Esc"))))),
      button("keys-change", "btn sm gapt", () => void chrome.tabs.create({ url: "chrome://extensions/shortcuts" }), ["Change in the browser's shortcut page"])),
    section("theme", "Theme", undefined,
      setting("Clip window and this page", undefined, choice("theme", "Theme", [["browser", "Follow the browser"], ["light", "Light"], ["dark", "Dark"]]))),
  ];
}

// --- What the toolbar icon tells -------------------------------------------

const LOOKS: [Look, string, string, string][] = [
  ["idle", "Nothing found", "The plain icon. Click it to clip the page you are on.", "On any page, until something below is known."],
  ["feed", "This page has a feed", "A small number on the icon. The clip window shows the feed on a line at its top.",
    "With automatic detection turned on. Without it, only after you open the clip window on the page."],
  ["saved", "Saved", "A tick on the icon: this page is in your vault.",
    "Only after you save the page, or open the clip window on a page you clipped before. The icon does not look pages up by itself."],
  ["locked", "Vault locked", "A small lock. Clipping still works: the page waits, encrypted, and you can read it after unlocking.",
    "Only after the clip window or a save has talked to the app."],
  ["off", "App not running", "The icon turns grey with a mark. Pages you keep wait in the browser until the app opens.",
    "Only after the clip window or a save tried to reach the app and got no answer."],
];

function iconPicture(which: Look, big = false): HTMLElement {
  const file = which === "locked" ? "locked" : which === "off" ? "off" : "icon";
  const mark = which === "feed" ? "1" : which === "saved" ? "✓" : which === "off" ? "!" : "";
  return el("span", { class: `xi xi-${which}${big ? " big" : ""}`, "aria-hidden": "true" },
    el("img", { src: `icons/${file}-32.png`, width: big ? 20 : 16, height: big ? 20 : 16, alt: "" }), mark !== "" && el("i", { class: "bd" }, mark));
}

function tipFor(which: Look): string {
  const name = settings.vaults.find((vault) => vault.id === settings.defaultVault)?.name ?? "Personal";
  return which === "feed" ? feedTitle(1) : which === "saved" ? `ClipCatcher: saved to ${name}`
    : which === "locked" ? appTitle("locked", name) : which === "off" ? appTitle("off") : PLAIN_TITLE;
}

function browserTop(which: Look): HTMLElement {
  return el("div", { class: "bz", role: "img", "aria-label": "A plain drawing of the top of a browser window, with the ClipCatcher icon in its toolbar" },
    el("div", { class: "bz-tabs" }, el("span", { class: "bz-tab" }, el("span", {}, "Your files should outlive the app")), el("span", { class: "bz-tab ghost" })),
    el("div", { class: "bz-bar" }, el("span", { class: "bz-c" }), el("span", { class: "bz-c" }), el("span", { class: "bz-c" }),
      el("span", { class: "bz-addr" }, "fieldnotes.example/files-outlive-apps"), el("span", { class: "bz-ico" }, icon("puzzle", 15)), iconPicture(which, true), el("span", { class: "bz-c" })));
}

function lookKey(event: KeyboardEvent): void {
  const at = LOOKS.findIndex(([id]) => id === look);
  const step = event.key === "ArrowDown" || event.key === "ArrowRight" ? 1 : event.key === "ArrowUp" || event.key === "ArrowLeft" ? -1 : 0;
  if (!step) return;
  event.preventDefault();
  look = LOOKS[(at + step + LOOKS.length) % LOOKS.length]![0];
  render();
  document.querySelector<HTMLElement>(`#look-${look}`)?.focus();
}

function toolbarView(): HTMLElement[] {
  return [
    head("The icon in your browser toolbar", el("a", { id: "to-settings", class: "btn sm", href: "#" }, icon("settings", 14), "Extension settings")),
    el("div", { class: "ext-cols" },
      el("section", { "aria-labelledby": "xt-1" }, el("h1", { id: "xt-1" }, "What the toolbar icon tells you"),
        el("p", { class: "lead" }, "One icon, five looks. Choose a look to see it in the toolbar."),
        browserTop(look),
        el("div", { class: "bz-tipline" }, el("span", { class: "muted" }, "When you point at it: "), el("span", { id: "tip", class: "bz-tip" }, tipFor(look))),
        el("div", { class: "xi-list", role: "radiogroup", "aria-label": "Icon look", keydown: lookKey as (event: never) => void }, ...LOOKS.map(([id, name, text, when]) =>
          button(`look-${id}`, "xi-row", () => { look = id; render(); }, [iconPicture(id), el("span", { class: "grow" }, el("b", {}, name), el("span", {}, text), el("small", {}, `Shown: ${when}`))],
            { role: "radio", "aria-checked": String(id === look), tabindex: id === look ? 0 : -1 })))),
      el("section", { class: "ext-side", "aria-label": "Good to know" },
        el("h2", {}, "Why it is not in the address bar"),
        el("p", {}, "Browsers do not let an extension put a button inside the address bar. The toolbar icon is the one place an extension may use, so it does the telling."),
        el("h2", {}, "Pin the icon"),
        el("p", {}, "The small marks are only seen while the icon is pinned. Open the puzzle-piece menu in the browser and choose the pin beside ClipCatcher."),
        el("div", { class: "row" }, el("span", { class: "bz-ico" }, icon("puzzle", 15)), icon("right", 14), el("span", { class: "chip" }, icon("pin", 12), pinned ? "ClipCatcher is pinned" : "Pin ClipCatcher")),
        el("h2", {}, "Finding feeds by itself"),
        el("p", {}, "To notice a feed before you click, the extension must be allowed to look at the pages you visit. That is a lot to ask, so it is off until you turn it on."),
        ...detection())),
  ];
}

// --- Page ------------------------------------------------------------------

function render(): void {
  const active = document.activeElement as HTMLInputElement | null;
  const focus = active?.id, typed = active instanceof HTMLInputElement ? active.value : undefined;
  const site = document.querySelector<HTMLInputElement>("#rule-site")?.value;
  const toolbar = location.hash === "#toolbar";
  page.className = toolbar ? "ext-page" : "ext-page narrow";
  page.dataset.view = toolbar ? "toolbar" : "settings";
  document.title = toolbar ? "ClipCatcher: the toolbar icon" : "ClipCatcher settings";
  page.replaceChildren(...(toolbar ? toolbarView() : settingsView()));
  const field = document.querySelector<HTMLInputElement>("#rule-site");
  if (field && site !== undefined && ruleError) field.value = site;
  const next = focus ? document.getElementById(focus) as HTMLInputElement | null : null;
  if (next) {
    next.focus();
    if (typed !== undefined && next instanceof HTMLInputElement && ruleError) next.value = typed;
  }
}

async function start(): Promise<void> {
  settings = await readSettings();
  applyTheme(settings.theme);
  // The switch follows the browser: a permission taken away there turns it off here.
  if (settings.detect && !await detectAllowed()) {
    await turnOff();
    settings = await readSettings();
  }
  try { pinned = (await chrome.action.getUserSettings()).isOnToolbar; } catch { pinned = undefined; }
  try { shortcut = (await chrome.commands.getAll()).find(({ name }) => name === "_execute_action")?.shortcut || undefined; } catch { shortcut = undefined; }
  render();
  await test();
}

addEventListener("hashchange", () => {
  render();
  scrollTo(0, 0);
  document.querySelector<HTMLElement>("h1")?.focus?.();
});
chrome.permissions?.onRemoved?.addListener(() => void readSettings().then(async (now) => {
  if (now.detect && !await detectAllowed()) await turnOff();
  settings = await readSettings();
  render();
}));

void start();

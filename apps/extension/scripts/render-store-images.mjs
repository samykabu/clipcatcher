/**
 * Renders docs/store/images from the built popup and settings page themselves, with invented
 * content and a stand-in for the browser and the desktop app.
 *
 * 5-app.png is the real desktop app with a clip the native host saved. It is made only when
 * CF_APP_DIR names a folder that holds clipperfeed-desktop.exe and clipperfeed-native-host.exe
 * in the build directory, for example a copy of a release build:
 *   CF_APP_DIR=<folder> npm run store:images -w @clipperfeed/extension
 * The app then runs with a profile and a vault of its own in the temp folder (e2e/screens/store.mjs).
 * Without CF_APP_DIR the picture in the folder stays as it is.
 */
import { copyFileSync, existsSync, mkdirSync, mkdtempSync, readFileSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { execFileSync, execSync } from "node:child_process";
import { chromium } from "@playwright/test";
import { popupBrowser } from "../test-support/popup-page.mjs";
import { article, vaults, feeds, folders } from "../test-support/samples.mjs";
import { COLORS, tile } from "./mark.mjs";

const out = fileURLToPath(new URL("../../../docs/store/images/", import.meta.url));
mkdirSync(out, { recursive: true });
const mark = readFileSync(new URL("../icons/mark.svg", import.meta.url), "utf8");
const tidy = folders.filter(({ path }) => path.length < 40 && !/^(Work|Travel|Recipes)/.test(path));
const sample = {
  vaults, url: "https://orbitnotes.example/2026/night-skies", title: "A field guide to night skies",
  markdown: "# A field guide to night skies\n\nFind a spot away from streetlights. Give your eyes twenty minutes to adjust.\n\n## What to pack\n\n- A red flashlight\n- A printed star map\n",
  modes: { article: { author: "Mara Lindqvist", published: "2026-03-14" } },
  feeds, folders: tidy, clips: tidy.reduce((sum, { clips }) => sum + clips, 0), categories: ["Design", "Technology"], suggested: "Technology",
  following: [{ feedUrl: feeds[1].url, category: "Technology" }],
  local: { settings: { props: "open" }, vaults: { [vaults[0].id]: { folder: "Research/Reading", recents: ["Research/Reading", "Design/Typography", "تقنية/أدوات"] } } },
};
const click = (id) => ({ page }) => page.click("#" + id);
// One rule, used by the rules picture and by the settings picture, so both show the same thing.
const rules = [{ site: "wiki.orbitnotes.example", vault: vaults[1].id }];
// At work the app has the Company vault open, and the rule sends the handbook there.
const atWork = [{ ...vaults[0], locked: true, open: false }, { ...vaults[1], locked: false, open: true }];
const ruled = { ...sample, vaults: atWork, url: "https://wiki.orbitnotes.example/handbook/release-notes", title: "How we write release notes",
  markdown: "# How we write release notes\n\nSay what changed for the reader, in the order they will meet it.\n\n## Before you publish\n\n- Read it aloud once\n- Name the version\n",
  modes: { article: { author: "Jonas Aldane", published: "2026-05-02" } }, feeds: [], following: [],
  local: { settings: { props: "open", defaultVault: vaults[0].id, rules }, vaults: {} } };
const shots = [
  { file: "1-vault", heading: "Choose where it goes", text: "Pick a vault and search its folders. Choose where this clip goes. ClipCatcher can start there next time.", steps: [click("vault")] },
  { file: "2-rules", heading: "Give a site its own vault", text: "Make a rule in settings. Pages on that site then start on the vault you chose.", sample: ruled, inset: true, steps: [] },
  { file: "3-dark", heading: "Read right to left", text: "Preview an Arabic article in the dark theme.", dark: true, steps: [] },
];

const base = `*{margin:0;box-sizing:border-box}body{font-family:"Segoe UI",sans-serif;background:${COLORS.animal};color:#fff;overflow:hidden}
  h1{font-family:Bahnschrift,"Segoe UI",sans-serif;font-weight:600;letter-spacing:-.5px}svg{display:block}`;
execSync("npm run build", { cwd: new URL("../", import.meta.url), stdio: "inherit" });
const browser = await chromium.launch({ channel: "msedge", headless: true });
try {
const popup = await popupBrowser(browser, { scale: 2 });
const canvas = await browser.newPage();

async function save(file, width, height, html) {
  await canvas.setViewportSize({ width, height });
  await canvas.setContent(`<style>${base}</style>${html}`);
  await canvas.evaluate(() => Promise.all([...document.images].map((image) => image.decode())));
  await canvas.screenshot({ path: `${out}${file}.png` });
}

const settings = await popupBrowser(browser, { width: 1280, height: 800, file: "options.html" });
const withRules = { vaults, pinned: true, local: { settings: { defaultVault: vaults[0].id, rules } } };
// The rules card of the settings page itself, for the rules picture.
const card = await popupBrowser(browser, { scale: 2, width: 760, height: 800, file: "options.html" });
const rulesCard = async () => {
  await card.open(withRules, "light");
  await card.page.waitForLoadState("networkidle");
  // The page draws itself again when the app answers, so the place is measured and cut out of one picture of the page.
  const box = await card.page.evaluate(() => { const { x, y, width, height } = document.querySelector('[aria-labelledby="sec-rules"]').getBoundingClientRect(); return { x, y, width, height }; });
  const image = await card.page.screenshot({ clip: box, fullPage: true });
  return image.toString("base64");
};

const popups = {};
for (const { file, heading, text, dark, steps, inset, sample: own } of shots) {
  await popup.open(dark ? { ...sample, modes: { article: { author: "ليلى الحسيني", published: "2026-04-09" } }, title: article.title, markdown: "# " + article.title + "\n\nلو توقّف تطبيق الملاحظات عن العمل اليوم، كيف ستفتح ما كتبته بالأمس؟\n\n## جرّب بنفسك\n\nافتح ملفاً نصياً من مجلد ملاحظاتك في محرّر آخر. تأكّد من أن العناوين والروابط ما زالت واضحة." } : own ?? sample, dark ? "dark" : "light");
  await popup.on("clip");
  for (const step of steps) await step(popup);
  await popup.page.evaluate(() => document.activeElement.blur());
  const box = await popup.page.evaluate(() => document.body.getBoundingClientRect().height);
  const image = await popup.page.screenshot({ clip: { x: 0, y: 0, width: 380, height: Math.ceil(box) } });
  popups[file] = image.toString("base64");
  await save(file, 1280, 800, `<style>body{display:grid;grid-template-columns:1fr 494px;gap:72px;align-items:center;height:800px;padding:0 96px}
    .brand{display:flex;align-items:center;gap:14px;font:600 24px Bahnschrift,"Segoe UI";margin-bottom:44px}h1{font-size:54px;line-height:1.1;text-wrap:balance}
    p{font-size:23px;line-height:1.5;margin-top:22px;color:${COLORS.ground};text-wrap:pretty}img{width:456px;max-height:712px;object-fit:contain;border-radius:12px;box-shadow:0 18px 50px #0007;outline:1px solid #ffffff2e;justify-self:end}
    img.inset{width:100%;margin-top:34px;justify-self:start}</style>
    <div><div class="brand">${mark.replace("<svg ", '<svg width="48" height="48" ')}ClipCatcher</div><h1>${heading}</h1><p>${text}</p>${inset ? `<img class="inset" src="data:image/png;base64,${await rulesCard()}">` : ""}</div>
    <img src="data:image/png;base64,${popups[file]}">`);
}
await settings.open(withRules, "light");
await settings.page.waitForLoadState("networkidle");
await settings.page.screenshot({ path: out + "4-settings.png" });
await save("tile-440x280", 440, 280, `<style>body{display:flex;align-items:center;gap:26px;height:280px;padding:0 36px}h1{font-size:40px}p{font-size:19px;line-height:1.35;margin-top:8px;color:${COLORS.ground};text-wrap:balance}</style>
  ${mark.replace("<svg ", '<svg width="112" height="112" style="flex:none" ')}<div><h1>ClipCatcher</h1><p>Clip pages. Follow feeds.</p></div>`);
// Edge shows its logo on grounds of its own, so the icon's ground fills the square here.
await save("edge-logo-300x300", 300, 300, tile("full", { round: 0, attributes: ' width="300" height="300"' }));
await save("marquee-1400x560", 1400, 560, `<style>body{display:flex;align-items:center;justify-content:center;gap:60px;height:560px;background:radial-gradient(ellipse at 25% 50%,${COLORS.animal},transparent 65%),#08231a}h1{font-size:140px;letter-spacing:-5px}</style>
  ${mark.replace("<svg ", '<svg width="290" height="290" ')}<h1>ClipCatcher</h1>`);
} finally {
  // Edge sometimes never answers the request to close. The pictures are written by then, and leaving ends it.
  await Promise.race([browser.close(), new Promise((done) => setTimeout(done, 10000))]);
}
console.log(`Rendered ${shots.length + 4} pictures to ${out}`);

const repo = fileURLToPath(new URL("../../../", import.meta.url));
const programs = process.env.CF_APP_DIR && resolve(process.env.CF_APP_DIR);
if (programs && existsSync(join(programs, "clipperfeed-desktop.exe")) && existsSync(join(programs, "clipperfeed-native-host.exe"))) {
  const made = mkdtempSync(join(tmpdir(), "store-picture-"));
  try {
    execFileSync(process.execPath, ["e2e/screens/store.mjs"], { cwd: repo, env: { ...process.env, CF_APP_DIR: programs, CF_SHOTS: made }, stdio: ["ignore", "ignore", "inherit"] });
    copyFileSync(join(made, "store-clip.png"), out + "5-app.png");
    console.log("Rendered 5-app.png from the app in " + programs);
  } finally { rmSync(made, { recursive: true, force: true }); }
} else {
  console.log("5-app.png was left as it is: set CF_APP_DIR to a folder with the two programs of the desktop app to render it.");
}
// Edge can stay open after the last picture; nothing else is left to do.
process.exit(0);

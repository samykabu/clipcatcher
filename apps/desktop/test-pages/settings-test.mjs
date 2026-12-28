// The vault gate and the settings window on their own page (test-pages/settings.html), on the mock.
// node test-pages/settings-test.mjs [name]   starts its own Vite server; CF_URL=http://127.0.0.1:1469 uses a running one.
import { chromium } from "playwright-core";
import assert from "node:assert/strict";
import { serveMock } from "./serve-mock.mjs";

const browser = await chromium.launch({ channel:"msedge", headless:true, args:["--proxy-server=direct://"] });
const served = process.env.CF_URL ? null : await serveMock("settings");
const url = (process.env.CF_URL ?? served.base) + "/test-pages/settings.html?mock=";
const fake = "four quiet sample words for testing";
const old = "correct horse battery staple notes";
let failed = 0;
// Checks are independent (own page, own mock), so four run at a time.
const tasks = [];
async function check(name, mock, test) {
 if (process.argv[2] && !name.match(process.argv[2])) return;
 const page = await browser.newPage({ viewport:{width:720,height:700} });
 const errors = [];
 page.on("pageerror", e => errors.push(e.name));
 page.setDefaultTimeout(12000);
 const role = (name, role="button") => page.getByRole(role,{name,exact:true});
 const click = name => role(name).click();
 const nav = name => page.locator(".pref-window nav button",{hasText:new RegExp("^"+name+"$")}).click();
 const fill = (name,value) => page.getByLabel(name,{exact:true}).fill(value);
 const see = text => page.getByText(text,{exact:true}).first().waitFor();
 const api = (method, request={}) => page.evaluate(([method,request]) => window.__TAURI_INTERNALS__.invoke(method,{request}),[method,request]);
 const choose = folder => page.evaluate(folder => window.__CF_MOCK__.pick({folder}),folder);
 const next = async () => {
  await fill("Passphrase",fake);
  await fill("Type it again",fake);
  await page.getByRole("checkbox",{name:/understand/}).click();
 };
 const key = async () => {
  const value = await page.locator(".pref-key code").innerText();
  await page.getByRole("checkbox",{name:/I saved/}).click();
  await fill("Type the recovery key back",value);
  await click("Confirm recovery key");
  await page.locator(".pref-key").waitFor({state:"detached"});
  assert(!JSON.stringify(await page.evaluate(() => ({...localStorage,...sessionStorage}))).includes(value));
 };
 const menu = async name => { await page.locator(".vaultsw").click(); await page.getByRole("menu").getByText(name,{exact:true}).click(); };
 try {
  await page.goto(url+mock);
  await page.locator(".vaultsw, .pref-mat h1").first().waitFor();
  await test({page,click,nav,fill,see,api,choose,next,key,role,menu});
  assert.deepEqual(errors,[]);
  assert(!await page.evaluate(secret => JSON.stringify({...localStorage,...sessionStorage}).includes(secret),fake));
  console.log("OK",name);
 } catch (error) {
  failed++;
  console.error("FAILED",name,error.message.split("\n").slice(0,4).join(" "),await page.locator("h1,h2,[role=alert]").allTextContents());
 } finally { await page.close(); }
}
try {
tasks.push(() => check("first run","firstRun",async ({nav,page,click,choose,next,key,api,role}) => {
 assert(await role("Continue").isDisabled());
 await choose("D:/made-up/new");
 await click("Create a new folder"); await click("Continue");
 await next(); await click("Create encrypted vault"); await key();
 await click("Skip"); await click("Skip"); await click("Finish without clipping");
 await page.locator(".vaultsw").waitFor();
 assert.equal((await api("session_get")).vault.encryption,"full");
}));
tasks.push(() => check("existing","firstRun,offline",async ({nav,page,click,choose,api,fill}) => {
 await choose("D:/made-up/old");
 await click("Choose a folder I have"); await click("Continue"); await click("Skip");
 await fill("Feed address","https://example.org/feed"); await click("Follow");
 await page.getByRole("alert").first().waitFor();
 await click("Skip"); await click("Finish without clipping"); await page.locator(".vaultsw").waitFor();
 assert.equal((await api("session_get")).vault.encryption,"none");
}));
tasks.push(() => check("unlock","locked",async ({nav,page,click,fill,see}) => {
 assert.equal(await page.locator("#app").count(),0);
 await fill("Passphrase","wrong"); await page.keyboard.press("Enter");
 await page.getByRole("alert").first().waitFor(); await click("Use Windows Hello");
 await see("Unknown origin"); await click("Review"); await click("Accept");
 await page.getByText("Unknown origin").waitFor({state:"detached"});
 await page.keyboard.press("Escape");
}));
tasks.push(() => check("security","",async ({nav,page,role,click,fill,key,api}) => {
 await click("Settings"); await click("Encryption and lock");
 await role("1 hour","radio").click();
 const vaultId = (await api("session_get")).vault.id;
 assert.equal((await api("lock_settings_get",{vaultId})).lockAfterMinutes,60);
 await click("Change passphrase"); await fill("Current passphrase",old);
 await fill("New passphrase",fake); await fill("Type it again",fake);
 await page.locator("form").getByText("Change passphrase").click();
 await click("New recovery key"); await fill("Current passphrase",fake);
 await page.locator("form").getByText("New recovery key").click(); await key();
 await click("Lock now"); await fill("Passphrase",fake); await click("Unlock"); await page.locator(".vaultsw").waitFor();
}));
tasks.push(() => check("preferences","slow:30",async ({nav,page,role,click,fill,api}) => {
 await page.keyboard.press("Control+,"); await fill("Search settings","properties"); await role("Always closed","radio").click();
 await fill("Search settings",""); await click("Appearance and start"); await role("Dark","radio").click();
 await page.waitForSelector("html[data-theme=dark]");
 await click("Clipping"); await role("Page","radio").click();
 await click("Feeds and reading"); await role("Show only unread","switch").click();
 await click("Suggestions"); await role("Learn from reading activity","switch").click();
 await click("Browser"); await page.getByRole("button",{name:/^Connect$|^Disconnect$/}).first().click();
 await page.locator(".pref-window nav").getByText("Keyboard shortcuts").click(); await click("About");
 assert.equal((await api("app_settings_get")).propertiesDefault,"closed");
 await click("Categories"); await click("New category");
 const arabic = "Rust ملفات ".repeat(4).trim();
 await fill("Category name",arabic); await click("Create");
 await page.getByText(arabic).waitFor();
 await page.locator(".pref-row").filter({hasText:arabic}).getByText("Delete").click();
 await click("Delete category");
 await page.locator(".pref-row").filter({hasText:arabic}).waitFor({state:"detached"});
}));
tasks.push(() => check("agents","",async ({nav,page,click,fill,role,api}) => {
 await click("Settings"); await nav("AI agents"); await click("New key");
 await fill("Name","A mock tool"); await role("Search","checkbox").click(); await role("Tech","checkbox").click(); await click("Create key");
 await page.getByLabel("Agent key",{exact:true}).waitFor(); await click("Done");
 const row = page.locator(".pref-row").filter({hasText:"A mock tool"});
 await row.getByText("Edit").click(); await role("Save clips","checkbox").click(); await click("Save changes");
 await row.getByText("Revoke").click(); await page.getByRole("dialog",{name:"Revoke key?"}).getByText("Revoke",{exact:true}).click();
 await click("Undo"); assert.equal((await api("agents_get")).keys.length,5);
}));
tasks.push(() => check("vaults","",async ({nav,page,click,menu,role,api}) => {
 await menu("Manage vaults"); await click("Manage Archive"); await role("Rename","menuitem").click();
 await page.getByRole("dialog",{name:"Rename vault"}).getByRole("textbox").fill("ملفات طويلة ".repeat(4).trim());
 await click("Rename"); await page.locator(".pref-vault").last().getByRole("button",{name:/Manage/}).click();
 await role("Remove from list","menuitem").click(); await click("Remove"); await click("Undo");
 assert.equal((await api("vaults_list")).length,3);
 await click("Done"); await menu("Company"); await page.locator(".vaultsw").filter({hasText:"Company"}).waitFor();
}));
tasks.push(() => check("migration","",async ({nav,page,menu,role,click,next,key,see}) => {
 await menu("Company"); await page.locator(".vaultsw").filter({hasText:"Company"}).waitFor();
 await click("Settings"); await click("Encryption and lock"); await click("Encrypt this vault");
 await role("Review 3","radio").click(); await page.getByRole("checkbox").first().click();
 await click("Continue"); await next(); await click("Set passphrase"); await key();
 await click("Encrypt 15 files now"); await click("Pause"); await click("Resume");
 await see("Some files failed"); await click("Try again"); await see("0 failed"); await click("Done");
}));
tasks.push(() => check("busy","partial",async ({nav,page,click,menu}) => {
 await click("Settings"); await click("Encryption and lock"); await click("Continue encrypting");
 await click("Resume"); await page.keyboard.press("Escape"); await page.keyboard.press("Escape");
 await menu("Company"); await click("Wait, then switch"); await page.locator(".vaultsw").filter({hasText:"Company"}).waitFor();
}));
tasks.push(() => check("errors","errors",async ({nav,page,click,role}) => {
 await click("Settings"); await click("Appearance and start"); await role("Dark","radio").click();
 await page.getByRole("alert").first().waitFor();
}));
tasks.push(() => check("unsaved","",async ({nav,page,click,menu,api}) => {
 await page.evaluate(async () => { window.addBlocker("edit","tab",()=> "Unsaved"); });
 await menu("Company"); await click("Cancel"); assert.equal((await api("session_get")).vault.name,"Personal");
 await menu("Company"); await click("Discard and switch"); await page.locator(".vaultsw").filter({hasText:"Company"}).waitFor();
}));
tasks.push(() => check("export","",async ({nav,page,click,choose,see}) => {
 await choose("D:/outside"); await click("Settings"); await click("Export");
 await page.getByRole("dialog",{name:"Export as plain Markdown"}).getByText("Choose folder").click();
 await page.getByRole("dialog",{name:"Write an unencrypted copy?"}).getByText("Export").click();
 await see("Export complete"); await see("D:/outside"); await click("Done");
}));
tasks.push(() => check("large","",async ({nav,page,menu,click,role}) => {
 await menu("Company"); await page.locator(".vaultsw").filter({hasText:"Company"}).waitFor();
 await page.evaluate(async () => {
   const { clips, vaults } = await import("/src/api/index.ts");
   const vaultId=(await vaults.sessionGet()).vault.id;
   for(let i=14;i<5000;i++) await clips.clipCreate({vaultId,title:"Rust ملفات ".repeat(8)+i,markdown:""});
 });
 await click("Settings"); await click("Encryption and lock"); await click("Encrypt this vault");
 await role("Encrypt 5000","radio").waitFor();
 const list = page.locator("[data-list]");
 await list.waitFor();
 assert((await list.locator("[data-idx]").count())<100);
 const top=await list.evaluate(el => {el.scrollTop=el.scrollHeight-el.clientHeight-10;return el.scrollTop;});
 await list.locator('[data-idx="31"]').waitFor();
 assert.equal(await list.evaluate(el=>el.scrollTop),top);
 await role("Review 3","radio").click(); await page.getByRole("checkbox").first().waitFor();
 await role("Encrypt 5000","radio").click(); await list.locator('[data-idx="31"]').waitFor();
 assert.equal(await list.evaluate(el=>el.scrollTop),top);
}));
tasks.push(() => check("lock during settings","",async ({nav,page,click,api}) => {
 await click("Settings"); await nav("AI agents"); await click("New key");
 await api("vault_lock",{vaultId:(await api("session_get")).vault.id});
 await page.locator(".pref-lock").waitFor();
 assert.equal(await page.getByRole("dialog").count(),0);
 assert.equal(await page.locator("#app").count(),0);
}));
tasks.push(() => check("recovery unlock and discard","locked",async ({nav,page,click,fill,see}) => {
 await click("Use the recovery key instead");
 await fill("Recovery key","K7QF-2MXD-9TRA-HV4C-PL8N-W3YE"); await click("Unlock with the recovery key");
 await see("Unknown origin"); await click("Review"); await click("Throw away");
 await page.getByRole("dialog",{name:"Throw away this clip?"}).getByText("Throw away",{exact:true}).click();
 await page.getByText("Unknown origin").waitFor({state:"detached"});
}));
tasks.push(() => check("key rotation","",async ({nav,page,click,key,fill,see}) => {
 await click("Settings"); await click("Encryption and lock"); await click("Re-encrypt");
 // Re-encrypting asks who you are and for a new passphrase; the current one is refused as the new one.
 const renewed = "seven lanterns drift over quiet harbour water";
 const start = page.locator("form").getByRole("button",{name:"Re-encrypt everything"});
 await page.getByText("After this only the new ones open the vault").waitFor();
 await fill("Current passphrase",old); await fill("New passphrase",old); await fill("Type it again",old);
 await page.locator("form [role=status]",{hasText:/Strong|Good/}).waitFor(); await start.click();
 await page.locator(".toast",{hasText:"different from the current one"}).waitFor();
 await fill("New passphrase",renewed); await fill("Type it again","not the same words at all here"); await page.locator("form [role=status]",{hasText:/Strong|Good/}).waitFor(); await page.keyboard.press("Tab");
 assert.ok(await start.isDisabled()); await page.locator("form [role=alert]",{hasText:"do not match"}).waitFor();
 await fill("Type it again",renewed); await start.click();
 await key(); await see("Re-encryption complete"); await page.keyboard.press("Escape"); await click("File activity"); await see("Re-encryption complete"); await click("Done");
 // From now on the new passphrase is the current one.
 await click("Decrypt"); await fill("Current passphrase",renewed);
 await page.locator("form").getByText("Remove encryption").click();
 await see("Decryption complete"); await click("Done"); await see("Encrypt this vault");
}));
tasks.push(() => check("keyboard and empty","",async ({nav,page,see,menu}) => {
 await page.keyboard.press("Control+,"); await page.getByLabel("Search settings").waitFor();
 await page.keyboard.type("properties"); await see("Always open");
 await page.keyboard.press("Escape"); await see("Encryption and lock"); await page.keyboard.press("Escape");
 await menu("Waiting clips"); await see("No clips waiting.");
}));
tasks.push(() => check("folder missing and duplicate","",async ({nav,page,choose,menu,click,api}) => {
 await menu("Manage vaults"); await click("Open folder as vault");
 await choose("D:/missing"); await click("Choose a folder I have"); await page.getByRole("alert").first().waitFor();
 const archive = (await api("vaults_list")).find(v=>v.name==="Archive");
 await choose(archive.path); await click("Choose a folder I have"); await click("Use listed vault"); await click("Open vault");
 await page.locator(".pref-lock").waitFor();
 assert.equal((await api("vaults_list")).length,3);
}));
tasks.push(() => check("moved or copied","",async ({nav,page,role,click,choose,menu,api}) => {
 const source=(await api("vaults_list")).find(v=>v.name==="Company");
 // The stock mock recognizes only identical paths. Simulate the same vault ID on a second drive.
 await page.evaluate(id => {
   const hub=window.__TAURI_INTERNALS__, original=hub.invoke;
   hub.invoke=async (cmd,args) => {
     const reply=await original(cmd,args);
     if(cmd==="vault_scan") reply.knownAs=id;
     if(cmd==="vault_add") window.duplicate=args.request.duplicate;
     return reply;
   };
 },source.id);
 for(const choice of ["moved","copied"]) {
   await menu("Manage vaults"); await click("Open folder as vault");
   await choose("D:/made-up/"+choice); await click("Choose a folder I have");
   await page.getByRole("combobox").waitFor();
   assert(await role("Continue").isDisabled());
   await page.getByRole("combobox").selectOption(choice); await click("Continue");
   await click("Done"); assert.equal(await page.evaluate(()=>window.duplicate),choice); await click("Done");
 }
}));
tasks.push(() => check("new vault and stale lock","",async ({nav,page,role,click,choose,menu,api,next,key,fill}) => {
 await menu("Manage vaults"); await click("New vault"); await fill("Name of the vault","Separate");
 await choose("D:/made-up/separate"); await click("Create a new folder"); await click("Continue"); await next();
 await click("Create encrypted vault"); await key(); await click("Open vault");
 await page.locator(".vaultsw").filter({hasText:"Separate"}).waitFor();
 const session=await api("session_get");
 await page.evaluate(s=>window.__CF_MOCK__.emit("session-changed",{...s,generation:s.generation-1,state:"locked"}),session);
 await click("Settings"); await click("Encryption and lock"); await click("Lock now");
 await page.locator(".pref-lock").waitFor();
 assert.equal(await role("Use Windows Hello").count(),0);
}));
tasks.push(() => check("files not accepted are listed","",async ({page,click,see,api}) => {
 // encryption_status.problems: files in the vault folder that this vault did not write.
 await page.evaluate(() => {
   const hub=window.__TAURI_INTERNALS__, original=hub.invoke;
   hub.invoke=async (cmd,args) => {
     const reply=await original(cmd,args);
     if(cmd==="encryption_status") reply.problems=[{path:"Inbox/planted note.md.age",code:"unknown_origin"},{path:"ملفات/غريب.md.age",code:"unknown_origin"}];
     return reply;
   };
 });
 await click("Settings"); await click("Encryption and lock");
 await see("2 files in this vault were not accepted");
 await see("Inbox/planted note.md.age"); await see("ملفات/غريب.md.age");
 const calls = await page.evaluate(async () => { const hub=window.__TAURI_INTERNALS__, o=hub.invoke; let n=0; hub.invoke=(c,a)=>{ if(c==="vault_reveal") n++; return o(c,a); };
   document.querySelector(".banner button, [class*=banner] button")?.click(); await new Promise(r=>setTimeout(r,200)); return n; });
 assert.equal(calls,1,"Show folder asks the hub");
}));
tasks.push(() => check("plugins in settings have one title","",async ({page,click,nav}) => {
 await click("Settings"); await nav("Plugins");
 const title = () => page.locator(".pref-main > header h2").innerText();
 assert.equal(await title(),"Plugins");
 await click("Add from the catalog");
 await page.locator(".pref-main > header h2",{hasText:"Plugin catalog"}).waitFor();
 await page.locator(".pref-body",{hasText:"13 plugins"}).waitFor();
 assert.equal(await page.locator(".pref-body h2:visible").count(),0);
 const band = await page.evaluate(() => Math.round(document.querySelector(".pref-body .pp-list:not([hidden])").getBoundingClientRect().top - document.querySelector(".pref-body").getBoundingClientRect().top));
 assert(band < 120, "the catalog starts "+band+"px below the top");
 assert.equal(await page.locator(".pref-body button:visible").first().innerText(),"Installed plugins");
 await page.locator(".pref-body button:visible",{hasText:"Installed plugins"}).click();
 await click("Diagrams, details");
 await page.locator(".pref-main > header h2",{hasText:"Diagrams"}).waitFor();
 await page.getByRole("heading",{name:"What it may touch"}).waitFor();
 assert.equal(await page.locator(".pref-body h2:visible").count(),0,"the plugin's name is the window's title only");
 await nav("About"); assert.equal(await title(),"About");
 await nav("Plugins"); assert.equal(await title(),"Plugins");
}));
tasks.push(() => check("file work shows alone","",async ({page,click,menu,role,choose}) => {
 await menu("Company"); await page.locator(".vaultsw").filter({hasText:"Company"}).waitFor();
 await click("Settings"); await click("Encryption and lock"); await click("Encrypt this vault");
 await page.getByRole("dialog",{name:"Encrypt existing files"}).waitFor();
 assert.equal(await page.locator(".pref-window").count(),0,"settings are not drawn around the step");
 assert.equal(await page.getByRole("dialog").count(),1);
 await page.getByText("What changes for you").waitFor();
 await click("Not now");
 await page.locator(".pref-main h2",{hasText:"Encryption and lock"}).waitFor();
 await page.keyboard.press("Escape");
 // The same steps from a vault's menu in Manage vaults.
 await menu("Manage vaults"); await click("Manage Company");
 assert.deepEqual((await page.getByRole("menu").locator(".mi").allInnerTexts()).map(t=>t.trim()),["Rename","Encrypt this vault","Export as plain Markdown","Show folder"]);
 await role("Encrypt this vault","menuitem").click();
 await page.getByRole("dialog",{name:"Encrypt existing files"}).waitFor();
 assert.equal(await page.getByRole("dialog").count(),1);
 await click("Not now"); await page.getByRole("dialog",{name:"Manage vaults"}).waitFor();
 await click("Manage Company"); await role("Export as plain Markdown","menuitem").click();
 await page.getByRole("dialog",{name:"Export as plain Markdown"}).waitFor();
 await click("Not now"); await page.getByRole("dialog",{name:"Manage vaults"}).waitFor();
 await click("Manage Personal");
 assert.deepEqual((await page.getByRole("menu").locator(".mi").allInnerTexts()).map(t=>t.trim()),["Rename","Unlock","Show folder","Remove from list"]);
 await page.keyboard.press("Escape");
 await click("Manage Archive"); await role("Unlock","menuitem").click();
 await page.locator(".pref-lock h1",{hasText:"Archive is locked"}).waitFor();
}));
tasks.push(() => check("lock screen shows no counts","locked",async ({page}) => {
 const text = (await page.locator(".pref-lock").innerText()).replace(/\s+/g," ");
 assert.match(text,/Clips wait encrypted until you unlock\. Feeds are paused/);
 assert(!/\d/.test(text.replace(/D:\\\S*/g,"")),"no numbers while locked: "+text);
}));
tasks.push(() => check("lock from the vault's menu","",async ({page,menu,click,role}) => {
 await menu("Manage vaults"); await click("Manage Personal");
 assert.deepEqual((await page.getByRole("menu").locator(".mi").allInnerTexts()).map(t=>t.trim()),["Rename","Lock now","Export as plain Markdown","Show folder"]);
 await role("Lock now","menuitem").click();
 await page.locator(".pref-lock h1",{hasText:"Personal is locked"}).waitFor();
}));
tasks.push(() => check("connections and port","",async ({nav,page,role,click,fill,api}) => {
 await click("Settings"); await nav("AI agents"); await click("Change port");
 await fill("Port","45000"); await click("Save");
 await role("Let agents connect","switch").click(); await click("VS Code"); await click("VS Code Insiders");
 assert.equal((await api("agents_get")).port,45000);
 await click("Browser"); const row=page.locator(".pref-row").filter({hasText:"Chrome"});
 const before=(await api("browser_connections")).find(b=>b.browser==="chrome").registered;
 await row.getByRole("button").click();
 await row.getByText(before?"Connect":"Disconnect",{exact:true}).click();
 assert.equal((await api("browser_connections")).find(b=>b.browser==="chrome").registered,before);
}));
await Promise.all(Array.from({length:4},async () => { for (let next; (next = tasks.shift());) await next(); }));
} finally { await browser.close(); await served?.close(); }
process.exitCode = failed ? 1 : 0;

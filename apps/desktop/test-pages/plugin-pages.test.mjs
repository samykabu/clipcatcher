// node --test test-pages/plugin-pages.test.mjs   starts its own Vite server in mock mode; CF_URL uses a running one.
import assert from "node:assert/strict";
import { test, after } from "node:test";
import { chromium } from "playwright-core";
import { serveMock } from "./serve-mock.mjs";
import { painted, preparing, slowPages } from "../test/sheets.mjs";

const browser=await chromium.launch({channel:"msedge",headless:true,args:["--proxy-server=direct://"]});
const served=process.env.CF_URL?null:await serveMock("plugins");
after(async()=>{await browser.close();await served?.close();});
const url=(process.env.CF_URL ?? served.base)+"/src/views/plugins/test.html";
async function fixture(t,query=""){
  const p=await browser.newPage({viewport:{width:720,height:780}});
  p.setDefaultTimeout(9000);
  const errors=[];
  p.on("pageerror",e=>errors.push(e.name));
  t.after(async()=>{await p.close();assert.deepEqual(errors,[]);});
  await p.goto(url+query);
  const btn=name=>p.getByRole("button",{name,exact:true}).first();
  const click=name=>btn(name).click();
  const sw=name=>p.getByRole("switch",{name,exact:true});
  const menu=name=>p.getByRole("menuitem",{name}).first().click();
  return {p,btn,click,sw,menu};
}
test("installed, grants, fields, update, preview and pinning",async t=>{
  const {p,btn,click,sw}=await fixture(t);
  const q=p.getByLabel("Search installed plugins");
  await q.fill("no match");
  await click("Clear search and filters");
  await btn("Clip to PDF, details").focus();
  await p.keyboard.press("ArrowDown");
  await p.keyboard.press("Enter");
  await click("Keep version 0.9.2");
  await click("Review version 1.0.0");
  await click("Allow and update");
  await p.getByText("Plugin updated.").waitFor();
  await click("Take back");
  await click("Allow this time");
  await click("Take back");
  await click("Always allow in this vault");
  await p.getByRole("combobox",{name:/Kind/}).selectOption("sequence");
  assert.equal(await p.getByRole("combobox",{name:/Direction/}).count(),0);
  await click("Use these next time");
  const number=p.locator("input[type=number]");
  await number.fill("201");
  assert.equal(await number.evaluate(el=>el.checkValidity()),false);
  await number.fill("55");
  await p.locator(".pp-fields input[type=text]").fill("Rust ملفات".repeat(5));
  await click("Save settings");
  await click("Installed plugins");
  await click("Diagrams, details");
  assert.equal(await number.inputValue(),"55");
  assert.equal(await p.getByRole("combobox",{name:/Kind/}).inputValue(),"sequence");
  await click("Forget saved options");
  const sample=p.getByLabel("Preview text");
  await sample.fill("!fail");
  await p.getByText("Couldn’t draw this preview.").waitFor();
  await sample.fill("One\nTwo");
  const frame=p.locator(".pp-preview iframe");
  assert.equal(await frame.getAttribute("sandbox"),"");
  assert.match(await frame.getAttribute("srcdoc"),/default-src 'none'/);
  await click("Zoom in");await click("Zoom out");
  await p.evaluate(async()=>{(await import("/src/shell/index.ts")).setTheme("dark");});
  await p.waitForFunction(()=>document.querySelector(".pp-preview iframe")?.srcdoc.includes("color-scheme:dark"));
  await click("Stop");await frame.waitFor({state:"detached"});
  await click("Refresh");await frame.waitFor();
  await click("Unpin");await click("Pin");
  await sw("Turn Diagrams off").click();await sw("Turn Diagrams on").click();
});
test("catalog filtering, detail, install, folder add, remove and undo",async t=>{
  const {p,click}=await fixture(t);
  await click("Category");
  await p.getByRole("menuitemradio",{name:"Editor"}).click();
  await click("Add from the catalog");
  await p.getByRole("dialog").getByRole("button",{name:"Export",exact:true}).click();
  await p.getByLabel("Search the catalog").fill("epub");
  await click("Clip to EPUB, details");
  await click("Install");
  await p.getByRole("dialog",{name:"Install Clip to EPUB?"}).getByRole("button",{name:"Install"}).click();
  await p.getByText("Plugin installed. Turn it on when ready.").waitFor();
  await click("Plugin catalog");await click("Installed plugins");
  await p.evaluate(()=>window.__CF_MOCK__.pick({folder:"D:\\Samples\\sample-plugin"}));
  await click("Add from a folder");await click("Add plugin");
  await click("Remove plugin");await click("Remove");await click("Undo");
  await p.getByLabel("Search installed plugins").fill("sample");
  await p.getByRole("button",{name:/sample plugin, details/i}).waitFor();
});
test("clip, folder, file, PDF flags, collision, result and cancel",async t=>{
  const {p,btn,click,menu,sw}=await fixture(t,"?theme=dark&revoke");
  await click("Close");
  await click("More plugin commands");await menu(/Save as PDF/);
  await click("Not now");
  await click("Save as PDF");await click("Allow this time");
  await p.locator(".pdf-warning").waitFor();
  for(const name of ["Cover page","Contents page","Pictures","Source addresses","Start each clip on a new page","Use these next time"])await sw(name).click();
  await p.getByRole("radio",{name:"Letter"}).click();
  await click("Choose folder");
  await p.getByLabel("File name").fill("Local-first.pdf");
  await click("Create PDF");await click("Keep both");
  await click("Open PDF");await click("Show in folder");await click("Dismiss PDF");
  // The status bar's entry brings the card back after it was dismissed.
  await p.locator(".pdf-job").waitFor({state:"detached"});
  await p.locator("button.si",{hasText:"PDF ready"}).click();
  await p.locator(".pdf-job",{hasText:"Open PDF"}).waitFor();
  await click("Dismiss PDF");
  await click("Export");await menu(/Reading list/);await click("Save as…");
  await p.getByText("File saved.").waitFor();
  await click("Folder");await menu(/Save folder/);
  await click("Clear all");assert(await btn("Create PDF").isDisabled());
  await click("Select all");await click("Move down");await click("Next clip");await click("Previous clip");
  await click("Create PDF");await p.locator(".pdf-job").getByRole("button",{name:"Cancel"}).click();
  await p.locator(".pdf-job").waitFor({state:"detached"});
});
test("editor keeps the selection while options are open, then inserts in one undo step",async t=>{
  const {p,click}=await fixture(t);
  await click("Close");
  await p.setViewportSize({width:1440,height:900});const content=p.locator(".cm-content").first();
  await content.click();await p.keyboard.press("Control+a");
  await p.locator('[data-tool="diagrams.make-diagram"]').click();
  await p.locator(".pp-preview iframe").waitFor();
  await p.waitForTimeout(5100);
  await click("Insert");
  await p.getByRole("dialog").waitFor({state:"detached"});
  await p.waitForFunction(()=>document.querySelector(".cm-content")?.textContent.includes("flow"));
  await p.keyboard.press("Control+z");
  await p.waitForFunction(()=>!document.querySelector(".cm-content")?.textContent.includes("flow"));
});
test("unconfigured, offline, locked, slow and error",async t=>{
  const {p,click,sw}=await fixture(t,"?mock=noCatalog");
  await click("Add from the catalog");await p.getByText("The catalog is not available yet").waitFor();
  await p.goto(url+"?mock=offline");await click("Add from the catalog");
  await p.getByText("The catalog cannot be reached.").waitFor();
  await p.goto(url+"?mock=locked");await p.getByText("Unlock the vault to manage plugins").waitFor();
  await p.goto(url+"?mock=slow:400,errors");
  await p.locator('[aria-busy=true]').first().waitFor();
  await sw("Turn Diagrams off").click();await p.locator(".toast.bad").waitFor();
});
test("5000 rows, mixed Arabic titles, scrolling and return",async t=>{
  const {p,click}=await fixture(t);
  await p.locator(".pp-row").first().waitFor();
  await p.evaluate(()=>{
    const api=window.__TAURI_INTERNALS__,invoke=api.invoke;
    api.invoke=async(...args)=>{
      const result=await invoke(...args);
      if(args[0]==="plugins_list")return [result[0],...Array.from({length:4999},(_,i)=>({...result[1],id:"extra-"+i,name:"ملفات طويلة ".repeat(10)+"Rust "+i}))];
      if(args[0]==="pdf_plan")return {...result,clips:Array.from({length:5000},(_,i)=>({...result.clips[0],id:"big-"+i,title:"ملفات طويلة ".repeat(20)+i}))};
      return result;
    };
    window.__CF_MOCK__.emit("plugins-changed",{pluginId:null});
  });
  await p.locator(".pp-row").nth(29).waitFor({state:"attached"});
  const scroll=p.locator(".pp-list:not([hidden]) [data-list]");
  await scroll.evaluate(el=>{el.scrollTop=el.scrollHeight;});
  await p.locator(".pp-row").nth(59).waitFor({state:"attached"});
  const y=await scroll.evaluate(el=>el.scrollTop);
  await p.locator(".pp-open").nth(29).click();
  await click("Installed plugins");
  assert(Math.abs(y-await scroll.evaluate(el=>el.scrollTop))<100);
  await click("Close");await click("Folder");
  await p.getByRole("menuitem",{name:/Save folder/}).click();
  await p.getByText("5000 selected").waitFor();
  assert(await p.locator(".pdf-clips [data-idx]").count()<=80);
  await click("Clear all");await click("Select all");
});


test("vault-relative folders, long text, information and live locking",async t=>{
  const {p,click}=await fixture(t);
  await p.evaluate(()=>{
    const api=window.__TAURI_INTERNALS__,invoke=api.invoke;
    api.invoke=async(...args)=>{
      const result=await invoke(...args);
      if(args[0]==="plugin_get" && result.id==="note-templates"){
        result.settings.push({type:"info",key:"notice",label:"Local settings"});
        result.settings.push({type:"longText",key:"body",label:"Note body",maxLength:10});
      }
      return result;
    };
  });
  await click("Note templates, details");
  await p.getByText("Local settings").waitFor();
  const folder=p.locator(".pp-fields select").last();
  await folder.locator("option").nth(2).waitFor({state:"attached"});
  await folder.selectOption({index:2});
  assert(!/^[A-Za-z]:/.test(await folder.inputValue()));
  const body=p.locator(".pp-fields textarea");
  await body.fill("ملفات طويلة جدا");
  assert.equal((await body.inputValue()).length,10);
  await p.evaluate(()=>window.__CF_MOCK__.set({locked:true}));
  await body.waitFor({state:"detached"});
  await p.getByText("Unlock the vault to manage plugins").waitFor();
});
test("pin menu, encrypted vault boundary and lock during PDF preview",async t=>{
  const {p,btn,click}=await fixture(t);
  await click("Close");
  const pin=p.getByRole("menuitemradio",{name:/Save as PDF/});
  await click("More plugin commands");await pin.click();
  await btn("Save as PDF").waitFor({state:"detached"});
  await click("More plugin commands");await pin.click();
  // Loading is seen first (the pages take a moment here), then sheets with something painted on them.
  const preview=p.locator(".pdf-preview"),sheets=["PDF cover","PDF contents","PDF clip"];
  await slowPages(p,700);
  await click("Save as PDF");
  await preparing(preview);
  await p.evaluate(()=>window.__CF_MOCK__.pick({folder:"D:\\Notes\\Exports"}));
  await click("Choose folder");
  await p.getByText("Choose a folder outside the encrypted vault.").waitFor();
  await painted(preview,sheets,"A4");
  await slowPages(p,0);
  await p.evaluate(() => {
    const api = window.__TAURI_INTERNALS__, original = api.invoke;
    api.invoke = async (name, args) => {
      const result = await original(name,args);
      if (name !== "pdf_pages") return result;
      api.invoke = original;
      return { ...result, clip: "" };
    };
  });
  await p.getByText("Letter", {exact:true}).click();
  await p.locator(".pdf-preview").getByText("Try again").click();
  await painted(preview,sheets,"Letter");
  await p.evaluate(()=>window.__CF_MOCK__.set({locked:true}));
  await p.locator(".pdf-layout").waitFor({state:"detached"});
});

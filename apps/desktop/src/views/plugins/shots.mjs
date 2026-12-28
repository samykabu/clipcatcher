import { chromium } from "playwright-core";
import { fileURLToPath } from "node:url";
const browser=await chromium.launch({channel:"msedge",headless:true,args:["--proxy-server=direct://"]});
try {
 for(const width of [1440,720])for(const theme of ["light","dark"]){
  const p=await browser.newPage({viewport:{width,height:width===1440?900:780}});
  p.setDefaultTimeout(15000);
  p.on("pageerror",e=>console.error(e.message.slice(0,150)));
  const click=name=>p.getByRole("button",{name,exact:true}).first().click();
  const shot=async(name,sel)=>{
    await p.locator(sel).first().waitFor();
    await p.waitForTimeout(130);
    await p.screenshot({path:fileURLToPath(new URL(`../../../test/shots/app-d-${name}-${width}-${theme}.png`,import.meta.url))});
  };
  await p.goto("http://127.0.0.1:15734/src/views/plugins/test.html?revoke&theme="+theme);
  await shot("plugins",".pp-row");
  await click("Diagrams, details");await shot("plugin",".pp-update");
  await click("Installed plugins");await click("Add from the catalog");await shot("catalog",".pp-list:not([hidden]) .pp-row");
  await click("Close");await click("Export");
  await p.getByRole("menuitem",{name:/Save as PDF/}).click();
  await shot("pdf-allow",".pp-rights");await click("Allow this time");
  await shot("pdf-options",".pdf-paper iframe");await click("Create PDF");
  await shot("pdf-progress",".pdf-job progress");await shot("pdf-done",".pdf-job .btn.pri");
  await p.close();
 }
}finally{await browser.close();}

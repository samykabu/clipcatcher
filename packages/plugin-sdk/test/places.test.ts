import {test} from "node:test";
import assert from "node:assert/strict";
import {readFileSync} from "node:fs";
import {validateManifest} from "../src/validate-manifest.ts";
test("all places and invalid declarations", async ()=>{
  const m=JSON.parse(readFileSync(new URL("../../../plugins/diagrams/manifest.json",import.meta.url),"utf8"));
  assert.deepEqual((await validateManifest(m)).errors,[]);
  for(const patch of [{options:[{key:"x",type:"secret",label:"X"}]}, {previews:[]}, {settings:[{key:"x",type:"text",scope:"app",label:"X"}]}])
    assert.equal((await validateManifest({...m,...patch})).valid,false);
});

import {checkAbiContract} from "../src/test-harness.ts";
test("the two shipped modules expose all commands and previews", async () => {
  for (const name of ["diagrams","clip-to-pdf"]) {
    const dir = new URL("../../../plugins/"+name+"/dist/",import.meta.url);
    const manifest = JSON.parse(readFileSync(new URL("manifest.json",dir),"utf8"));
    const wasm = new WebAssembly.Module(readFileSync(new URL(manifest.entryPoint,dir)));
    const exports = WebAssembly.Module.exports(wasm).map(e=>e.name);
    const check = async (names:string[]) => (await checkAbiContract({manifest,exports:names,calledCapabilities:[]})).checks;
    assert.deepEqual((await check(exports)).filter(c=>!c.passed),[]);
    assert.ok((await check(exports.filter(n=>n!=="on_preview"))).some(c=>!c.passed));
  }
});

// Run after window_answers with CF_HUB_ANSWERS pointing at target/answers.json.
import { execFileSync } from "node:child_process";
import { existsSync, mkdirSync, readFileSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { createRequire } from "node:module";

const folder = "apps/desktop/src/api/contract";
const dest = "target/hub-contract";
mkdirSync(dest, { recursive: true });
for (const name of ["commands","common","clips","feeds","plugins","settings","vaults"]) {
  const source = join(folder, name + ".ts").replaceAll("\\","/");
  const content = existsSync(source) ? readFileSync(source) :
    execFileSync("git", ["show", "part/cm-contract:" + source]);
  writeFileSync(join(dest, name + ".ts"), content);
}
const file = process.env.CF_HUB_ANSWERS || "target/answers.json";
const replies = JSON.parse(readFileSync(file));
const live = file.replace(/\.json$/, ".live.json");
if (existsSync(live)) Object.assign(replies, JSON.parse(readFileSync(live)));
const pdf = file.replace(/\.json$/, ".pdf.json");
if (existsSync(pdf)) Object.assign(replies, JSON.parse(readFileSync(pdf)));
const contract = readFileSync(join(dest, "commands.ts"), "utf8");
const missing = [...contract.matchAll(/^  (\w+): m\("([^"]+)", "[^"]+", "([^"]+)"/gm)]
  .filter(([, name, area, owner]) => !(name in replies) &&
    !(["lock", "encryption"].includes(area) && ["encrypt", "migrate"].includes(owner)))
  .map(([, name]) => name);
const checks = ['import type { CommandMap } from "./commands";'];
for (const [name, reply] of Object.entries(replies)) {
  // Structural assignment permits extra fields carried for the previous window.
  checks.push("const " + name + " = " + JSON.stringify(reply) + (reply === null ? ";" : " as const;"));
  checks.push('const checked_' + name + ': CommandMap["' + name + '"]["out"] = mutable(' + name + ');');
}
checks.push("type Mutable<T> = { -readonly [P in keyof T]: Mutable<T[P]> }; declare function mutable<T>(v:T): Mutable<T>;");
writeFileSync(join(dest,"check.ts"), checks.join("\n"));
const require = createRequire(import.meta.url);
const tsc = require.resolve("typescript/bin/tsc", { paths: [process.cwd(), "../contract"] });
execFileSync(process.execPath, [tsc,"--noEmit","--strict","--skipLibCheck","--target","es2022","--moduleResolution","bundler","--module","esnext",join(dest,"check.ts")], {stdio:"inherit"});
console.log(Object.keys(replies).length,"real replies checked");
if (missing.length) {
  const windows = new Set(["app_open_address", "app_reveal_data_folder", "app_pick_folder", "app_pick_file",
    "vault_reveal", "folder_reveal", "clip_show_in_folder", "trash_reveal", "pdf_show", "agent_client_setup"]);
  const needed = missing.filter(name => !windows.has(name));
  console.log("Windows actions skipped", missing.filter(name => windows.has(name)).join(", "));
  if (needed.length) console.log("Still need replies for", needed.join(", "));
  if (process.argv.includes("--all") || (needed.length && process.argv.includes("--non-window"))) process.exitCode = 1;
}

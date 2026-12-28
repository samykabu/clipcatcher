/**
 * Makes the Chrome and Edge upload files from a fresh build:
 *   npm run package -w @clipperfeed/extension
 * The `key` field stays out: it belongs to local development, and each store
 * signs with its own key and gives the extension its own ID.
 */
import { execSync } from "node:child_process";
import { mkdirSync, readFileSync, readdirSync, writeFileSync } from "node:fs";
import { fileURLToPath, pathToFileURL } from "node:url";
import { unzip, zip } from "./zip.mjs";

const root = new URL("../", import.meta.url);
const read = (name) => readFileSync(new URL(name, root));

/** What is wrong with an upload file. Empty means it is ready. */
export function check(archive, version) {
  const problems = [];
  const files = unzip(archive);
  const need = (ok, text) => { if (!ok) problems.push(text); };
  const text = (name) => files.get(name)?.toString("utf8") ?? "";
  let manifest = {};
  try { manifest = JSON.parse(text("manifest.json")); } catch { problems.push("manifest.json is missing or damaged"); }

  need(manifest.manifest_version === 3, "manifest_version must be 3");
  need(manifest.version === version && /^\d+(\.\d+){1,3}$/.test(version), `the version must be ${version}`);
  need(manifest.name && manifest.name.length <= 75, "the name must have 1 to 75 characters");
  need(manifest.description && manifest.description.length <= 132, "the description must have 1 to 132 characters");
  need(/^\d+/.test(manifest.minimum_chrome_version ?? ""), "minimum_chrome_version is missing");
  for (const key of ["key", "update_url", "content_scripts", "host_permissions", "externally_connectable", "web_accessible_resources"]) {
    need(!(key in manifest), `the manifest must not have ${key}`);
  }
  need(JSON.stringify(manifest.permissions?.toSorted()) === '["activeTab","nativeMessaging","scripting","storage"]', "the permissions changed");
  // The one optional permission: the feed number on the icon, asked for when the owner turns it on.
  need(JSON.stringify(manifest.optional_host_permissions) === '["http://*/*","https://*/*"]', "the optional host permissions changed");
  need(!("optional_permissions" in manifest), "the manifest must not have optional_permissions");
  need(manifest.options_ui?.page === "options.html" && manifest.options_ui.open_in_tab === true, "the settings page must open in a tab");
  need(!/unsafe|https?:|\*/.test(manifest.content_security_policy?.extension_pages ?? "unsafe"), "the content security policy is too open");

  const used = [manifest.background?.service_worker, manifest.action?.default_popup, manifest.options_ui?.page,
    ...Object.values(manifest.icons ?? {}), ...Object.values(manifest.action?.default_icon ?? {}), ...STATE_ICONS];
  for (const page of ["popup.html", "options.html"]) {
    for (const [, name] of text(page).matchAll(/(?:src|href)="([^"#]+)"/g)) used.push(name);
    need(!/<script(?![^>]*\ssrc="dist\/[\w-]+\.js")|\son\w+=|style=|https?:/i.test(text(page)), `${page} has inline code, inline style or an outside address`);
  }
  for (const [name, data] of files) {
    need(/^(manifest\.json|(popup|options)\.(html|css)|base\.css|icons\/(mark-small\.svg|(icon|off|locked)-\d+\.png)|dist\/[\w-]+\.js|dist\/[\w-]*LICENSE(\.md)?)$/.test(name), `${name} does not belong in the package`);
    if (!name.endsWith(".js")) continue;
    const code = data.toString("utf8");
    for (const [, spec] of code.matchAll(/^\s*(?:import|export)\s+(?:[\w*{][^"';=()]*\sfrom\s+)?["']([^"']+)["']/gm)) {
      need(spec.startsWith("./"), `${name} imports ${spec}`);
      used.push("dist/" + spec.slice(2));
    }
    need(!/sourceMappingURL|\beval\(|new Function\(|importScripts\(|\bimport\(/.test(code), `${name} has a source map or loads code at run time`);
  }
  for (const name of ["dist/content.js", "dist/capture-page.js", "dist/feed-count.js"]) used.push(name);
  for (const name of new Set(used)) need(files.has(name), `${name} is used but missing`);
  for (const name of files.keys()) {
    need(name.includes("LICENSE") || name === "manifest.json" || used.includes(name), `${name} is packed but not used`);
  }
  for (const [size, name] of Object.entries(manifest.icons ?? {})) {
    need(files.get(name)?.readUInt32BE(16) === Number(size), `${name} is not ${size} pixels wide`);
  }
  need([16, 32, 48, 128].every((size) => manifest.icons?.[size]), "an icon size is missing");
  return problems;
}

/** The icon's other looks, set by the worker. */
const STATE_ICONS = ["off", "locked"].flatMap((look) => [16, 32].map((size) => `icons/${look}-${size}.png`));

export function build() {
  const { key: _key, ...manifest } = JSON.parse(read("manifest.json"));
  const names = ["popup.html", "popup.css", "options.html", "options.css", "base.css", "icons/mark-small.svg", ...Object.values(manifest.icons), ...STATE_ICONS,
    ...readdirSync(new URL("dist/", root)).filter((name) => /\.js$|LICENSE/.test(name)).map((name) => "dist/" + name)].sort();
  return zip([["manifest.json", Buffer.from(JSON.stringify(manifest, null, 2) + "\n")], ...names.map((name) => [name, read(name)])]);
}

if (import.meta.url === pathToFileURL(process.argv[1] ?? "").href) {
  const { version } = JSON.parse(read("package.json"));
  execSync("npm run build", { cwd: fileURLToPath(root), stdio: ["ignore", "ignore", "inherit"] });
  const archive = build();
  const problems = check(archive, version);
  if (problems.length > 0) {
    console.error(`The package is not ready:\n- ${problems.join("\n- ")}`);
    process.exit(1);
  }
  mkdirSync(new URL("dist-store/", root), { recursive: true });
  for (const store of ["chrome", "edge"]) {
    const file = new URL(`dist-store/clipcatcher-${store}-${version}.zip`, root);
    writeFileSync(file, archive);
    console.log(`${fileURLToPath(file)} (${unzip(archive).size} files, ${Math.ceil(archive.length / 1024)} KB)`);
  }
}

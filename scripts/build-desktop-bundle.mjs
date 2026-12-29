import { execFileSync, execSync } from "node:child_process";
import { copyFileSync, existsSync, mkdirSync, writeFileSync } from "node:fs";
import { fileURLToPath } from "node:url";
import { join } from "node:path";
import { readExtensionIds } from "./extension-ids.mjs";

const root = fileURLToPath(new URL("../", import.meta.url));
const triple = process.env.TAURI_ENV_TARGET_TRIPLE
  ?? execFileSync("rustc", ["-vV"], { encoding: "utf8" }).match(/^host: (.+)$/m)?.[1]?.trim();

if (triple?.includes("-windows-")) {
  const ids = readExtensionIds();
  const arch = { x86_64: "x64", i686: "x86", aarch64: "arm64" }[triple.split("-")[0]];
  if (!arch) throw new Error(`Unsupported Windows target ${triple}`);

  const target = join(root, "target");
  const direct = arch === "arm64";
  if (direct && !process.env.OPENSSL_LIB_DIR) throw new Error("Run scripts/hosted-openssl-arm64.ps1 before building ARM64");
  execFileSync(direct ? "cargo" : "pwsh", [
    ...(direct ? [] : ["-NoProfile", "-File", "scripts/cargo-static.ps1"]),
    "build", "--locked", "-p", "clipperfeed-native-host", "--release",
    "--target", triple, "--target-dir", target,
  ], { cwd: root, stdio: "inherit" });

  const stage = join(target, "clipperfeed-installer", arch);
  const host = "clipperfeed-native-host.exe";
  mkdirSync(stage, { recursive: true });
  // Same choice as scripts/cargo-static.ps1.
  const openssl = process.env.OPENSSL_DIR ?? [join("ClipperFeedBuild", "OpenSSL-Win64"), "OpenSSL-Win64"]
    .map(dir => join(process.env.ProgramFiles, dir)).find((dir, index) => index || existsSync(dir));
  execFileSync(process.execPath, ["scripts/notices.mjs", join(stage, "THIRD-PARTY-NOTICES.txt")], {
    cwd: root, stdio: "inherit", env: { ...process.env, OPENSSL_DIR: openssl },
  });
  copyFileSync(join(target, triple, "release", host), join(stage, host));
  writeFileSync(join(stage, "extension-ids.json"), JSON.stringify(ids, null, 2) + "\n");
}

execSync("npm run build -w @clipperfeed/desktop", { cwd: root, stdio: "inherit" });

// Exercise the packaged desktop and browser host with an empty, isolated profile.
import assert from "node:assert/strict";
import { spawn, spawnSync } from "node:child_process";
import { mkdtempSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { setTimeout as delay } from "node:timers/promises";

const bin = process.argv[2];
const root = mkdtempSync(join(tmpdir(), "clipperfeed-"));
const env = { ...process.env, HOME: root, CLIPPERFEED_PROFILE_DIR: join(root, "smoke") };
const app = spawn(join(bin, "clipperfeed-desktop"), [], { env, stdio: "inherit" });
try {
  const body = Buffer.from(JSON.stringify({ protocolVersion: 1, type: "vault.list", payload: { requestId: "smoke" } }));
  const input = Buffer.alloc(4 + body.length);
  input.writeUInt32LE(body.length);
  body.copy(input, 4);
  let reply;
  for (let i = 0; i < 40; i++) {
    await delay(500);
    assert.equal(app.exitCode, null, "desktop exited during startup");
    const host = spawnSync(join(bin, "clipperfeed-native-host"), [], { env, input, timeout: 7000 });
    assert.equal(host.status, 0, host.stderr.toString());
    assert.equal(host.stdout.readUInt32LE(), host.stdout.length - 4);
    reply = JSON.parse(host.stdout.subarray(4));
    if (reply.payload.error?.code !== "hub_unavailable") break;
  }
  assert.equal(reply.type, "vault.list.result", JSON.stringify(reply));
  assert.equal(reply.payload.requestId, "smoke");
  assert.deepEqual(reply.payload.vaults, []);
} finally {
  app.kill();
  if (app.exitCode === null && app.signalCode === null) await new Promise(resolve => app.once("exit", resolve));
  rmSync(root, { recursive: true, force: true });
}

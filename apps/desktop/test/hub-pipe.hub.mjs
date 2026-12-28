import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import test from "node:test";

test("Windows hub pipe serves the current user and rejects anonymous access", {
  skip: process.platform === "win32" ? false : "Windows named pipes and access tokens are unavailable",
}, () => {
  const name = "hub_pipe::tests::windows_pipe_accepts_current_user_rejects_anonymous_and_recovers";
  const run = spawnSync("cargo", ["test", "-p", "clipperfeed-desktop", "--lib", name, "--", "--exact"], {
    cwd: new URL("../../../", import.meta.url),
    encoding: "utf8",
    timeout: 360_000,
    windowsHide: true,
  });
  assert.ifError(run.error);
  assert.equal(run.status, 0, `${run.stdout}\n${run.stderr}`);
  assert.ok(run.stdout.includes(`test ${name} ... ok`), run.stdout);
});

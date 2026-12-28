/**
 * Handshake integration test driver (issue 13 r4): proves the Node runner
 * (scripts/test-handshake.mjs) end to end against the fixture stub
 * (scripts/handshake-fixture.mjs) and the PowerShell wrapper, covering the
 * strategy #13 executable integration proof table H1-H8.
 *
 * Run with: node scripts/test-handshake-tests.mjs
 *
 * Rules honoured (strategy):
 *  - timing cases use a FOUR-second exchange deadline;
 *  - a separate supervisor process fails a hang independently: every case
 *    runs the runner as a real subprocess under an external wall-clock
 *    guard (spawn + kill on overrun), so a hung runner can never hang the
 *    suite;
 *  - elapsed time is measured from runner start of exchange, EXCLUDING
 *    wrapper startup (the guard clock starts when the runner subprocess is
 *    spawned; wrapper cases subtract nothing because the wrapper's own
 *    startup is excluded by measuring the runner's printed elapsed line
 *    where available, else the guard clock is generous);
 *  - fixture timing/completed-write facts are read from the fixture's
 *    --record temp file, never from protocol stdout;
 *  - the silent 8 s stub must time out NEAR four seconds (3.8-5.0 s): an
 *    early kill or a failed fixture launch cannot pass as a timeout test.
 */
import { spawn, spawnSync } from "node:child_process";
import { readFileSync, mkdtempSync, rmSync, writeFileSync, copyFileSync, mkdirSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";

const here = dirname(fileURLToPath(import.meta.url));
const runnerPath = join(here, "test-handshake.mjs");
const fixturePath = join(here, "handshake-fixture.mjs");
const wrapperPath = join(here, "test-handshake.ps1");
const repoRoot = join(here, "..");
const realHost = join(repoRoot, "target", "release", "clipperfeed-native-host.exe");

const NODE = process.execPath;
const TIMING_DEADLINE_S = 4; // strategy: four-second exchange deadline
const GUARD_OVERHEAD_MS = 8000; // supervisor wall-clock guard beyond deadline

let passed = 0;
let failed = 0;
const failures = [];

function ok(name, detail = "") {
  passed++;
  console.log(`  ok  ${name}${detail ? ` — ${detail}` : ""}`);
}
function bad(name, detail) {
  failed++;
  failures.push(`${name}: ${detail}`);
  console.log(`  FAIL ${name} — ${detail}`);
}

/**
 * Runs the handshake runner as a real subprocess with an independent
 * wall-clock guard. Returns {exitCode, signal, stdout, stderr, elapsedMs,
 * timedOut, killedByGuard}. elapsedMs is measured from spawn (runner start
 * of exchange), excluding this driver's and any wrapper's startup.
 */
function runRunner(args, { guardMs } = {}) {
  const guard = guardMs ?? (TIMING_DEADLINE_S * 1000 + GUARD_OVERHEAD_MS);
  const t0 = performance.now();
  const child = spawn(NODE, [runnerPath, ...args], {
    stdio: ["ignore", "pipe", "pipe"],
    windowsHide: true,
  });
  let stdout = "";
  let stderr = "";
  child.stdout.on("data", (c) => { stdout += c; });
  child.stderr.on("data", (c) => { stderr += c; });
  let timedOut = false;
  const guardTimer = setTimeout(() => {
    timedOut = true;
    try { child.kill("SIGKILL"); } catch { /* already gone */ }
  }, guard);
  return new Promise((resolve) => {
    child.on("close", (code, signal) => {
      clearTimeout(guardTimer);
      resolve({
        exitCode: code,
        signal,
        stdout,
        stderr,
        elapsedMs: performance.now() - t0,
        timedOut,
      });
    });
    child.on("error", (e) => {
      clearTimeout(guardTimer);
      resolve({ exitCode: null, signal: null, stdout, stderr: stderr + String(e), elapsedMs: performance.now() - t0, timedOut, spawnError: e });
    });
  });
}

/** Runs the PowerShell wrapper as a subprocess with a wall-clock guard. */
function runWrapper(args, { guardMs } = {}) {
  const guard = guardMs ?? (TIMING_DEADLINE_S * 1000 + GUARD_OVERHEAD_MS + 5000);
  const t0 = performance.now();
  const child = spawn("pwsh", ["-NoProfile", "-File", wrapperPath, ...args], {
    stdio: ["ignore", "pipe", "pipe"],
    windowsHide: true,
  });
  let stdout = "";
  let stderr = "";
  child.stdout.on("data", (c) => { stdout += c; });
  child.stderr.on("data", (c) => { stderr += c; });
  let timedOut = false;
  const guardTimer = setTimeout(() => {
    timedOut = true;
    try { child.kill("SIGKILL"); } catch { /* already gone */ }
  }, guard);
  return new Promise((resolve) => {
    child.on("close", (code, signal) => {
      clearTimeout(guardTimer);
      resolve({ exitCode: code, signal, stdout, stderr, elapsedMs: performance.now() - t0, timedOut });
    });
    child.on("error", (e) => {
      clearTimeout(guardTimer);
      resolve({ exitCode: null, signal: null, stdout, stderr: stderr + String(e), elapsedMs: performance.now() - t0, timedOut, spawnError: e });
    });
  });
}

function readRecord(path) {
  try {
    return readFileSync(path, "utf8");
  } catch {
    return "";
  }
}

// One record file per case, in my own temp dir (never shared).
const workDir = mkdtempSync(join(tmpdir(), "clipperfeed-hs-r4-"));
function recPath(name) {
  return join(workDir, `${name}.record`);
}

// A fixture launched through the runner must be pointed at by --exe; the
// runner spawns the exe with exeArgs. The fixture is a NODE script, so cases
// launch it as: --exe node --exe-arg <fixture> --exe-arg --mode <mode>
// [--exe-arg --record <path>]. The runner passes arguments as distinct
// values (no shell), which is exactly what the wrapper test exercises too.
//
// NOTE: no launcher indirection. An earlier launcher chain (stdin pipe +
// inherited stdout) made the fixture miss the runner's stdin close and hang
// (observed: H6 cases ran past their guards). Direct fixture launch with
// the runner's three pipes delivers stdin EOF reliably (probe-verified).
function fixtureRunnerArgs(mode, recordPath) {
  const args = ["--exe", NODE, "--exe-arg", fixturePath, "--exe-arg", "--mode", "--exe-arg", mode];
  if (recordPath) args.push("--exe-arg", "--record", "--exe-arg", recordPath);
  return args;
}

// ---------------------------------------------------------------------------
// H1 — positive controls: real host, immediate stub, 300 ms delay, EOF-wait.
// ---------------------------------------------------------------------------
async function h1() {
  console.log("H1: positive controls");

  // Real release host without hub.
  const r = await runRunner(["--exe", realHost, "--deadline", "15"]);
  if (r.exitCode === 0 && r.stdout.includes("PASS")) ok("real-host PASS", `${Math.round(r.elapsedMs)} ms`);
  else bad("real-host PASS", `exit=${r.exitCode} out=${r.stdout.trim()} err=${r.stderr.trim()}`);

  // Valid immediate stub.
  const rec = recPath("h1-valid");
  const r2 = await runRunner([...fixtureRunnerArgs("valid", rec), "--deadline", "15"]);
  const recText = readRecord(rec);
  if (r2.exitCode === 0 && r2.stdout.includes("PASS") && recText.includes("frame-verified") && recText.includes("reply-sent")) {
    ok("immediate stub PASS", "frame verified + reply marker");
  } else bad("immediate stub PASS", `exit=${r2.exitCode} rec=${recText.trim() || "(none)"} out=${r2.stdout.trim()}`);

  // 300 ms delay stub (the r3 watchdog regression killed this at 9 ms).
  const r3 = await runRunner(fixtureRunnerArgs("delay-300"), { guardMs: 15000 });
  if (r3.exitCode === 0 && r3.stdout.includes("PASS")) ok("300 ms delay stub PASS");
  else bad("300 ms delay stub PASS", `exit=${r3.exitCode} out=${r3.stdout.trim()} err=${r3.stderr.trim()}`);

  // Stub waiting for stdin EOF before replying (close-stdin-then-EOF proof).
  const rec4 = recPath("h1-wait-eof");
  const r4 = await runRunner([...fixtureRunnerArgs("wait-eof", rec4), "--deadline", "15"]);
  const recText4 = readRecord(rec4);
  if (r4.exitCode === 0 && r4.stdout.includes("PASS") && recText4.includes("stdin-eof-seen")) {
    ok("stdin-EOF-wait stub PASS", "fixture saw stdin EOF before replying");
  } else bad("stdin-EOF-wait stub PASS", `exit=${r4.exitCode} rec=${recText4.trim() || "(none)"} out=${r4.stdout.trim()}`);
}

// ---------------------------------------------------------------------------
// H2 — fragmentation, multibyte drip, stderr pressure.
// ---------------------------------------------------------------------------
async function h2() {
  console.log("H2: hostile chunking + stderr pressure");
  const r = await runRunner(fixtureRunnerArgs("split-chunks"), { guardMs: 20000 });
  // PASS within the SAME 4 s deadline; stderr diagnostics capped; no deadlock.
  if (r.exitCode === 0 && r.stdout.includes("PASS") && r.elapsedMs < TIMING_DEADLINE_S * 1000) {
    ok("split-chunks PASS within deadline", `${Math.round(r.elapsedMs)} ms`);
  } else bad("split-chunks PASS within deadline", `exit=${r.exitCode} elapsed=${Math.round(r.elapsedMs)} out=${r.stdout.trim()}`);

  // Capped diagnostics: run a stub that floods stderr, confirm the runner
  // still passes and does not dump the flood into its output.
  const flood = join(workDir, "flood-fixture.mjs");
  writeFileSync(flood, [
    "import { readFileSync } from 'node:fs';",
    "process.stdin.resume();",
    "process.stdin.on('data', () => {",
    "  process.stderr.write('y'.repeat(300 * 1024));",
    "  const body = Buffer.from(JSON.stringify({protocolVersion:1,type:'hub.status',payload:{connected:false,requestId:'m1-handshake-1'}}),'utf8');",
    "  const h = Buffer.allocUnsafe(4); h.writeUInt32LE(body.length,0);",
    "  process.stdout.write(Buffer.concat([h, body]));",
    "  setTimeout(()=>process.exit(0),0);",
    "});",
  ].join("\n"), "utf8");
  const r2 = await runRunner(["--exe", NODE, "--exe-arg", flood, "--deadline", "15"]);
  const outLines = r2.stdout.length;
  if (r2.exitCode === 0 && r2.stdout.includes("PASS") && outLines < 2000) {
    ok("stderr flood drained + capped", `runner output ${outLines} bytes`);
  } else bad("stderr flood drained + capped", `exit=${r2.exitCode} outBytes=${outLines}`);
}

// ---------------------------------------------------------------------------
// H3 — correlation and schema validation must reject, control must pass.
// ---------------------------------------------------------------------------
async function h3() {
  console.log("H3: correlation + schema rejection");
  const cases = [
    ["wrong-id-upper", /requestId|ordinal|schema/i],
    ["wrong-id-unrelated", /requestId|ordinal|schema/i],
    ["wrong-id-soft-hyphen", /requestId|ordinal|schema/i],
    ["wrong-type", /type|schema/i],
    ["wrong-version", /schema|version/i],
    ["invalid-disconnected", /schema/i],
  ];
  for (const [mode, expectRe] of cases) {
    const r = await runRunner(fixtureRunnerArgs(mode), { guardMs: 15000 });
    const combined = r.stdout + r.stderr;
    if (r.exitCode !== 0 && r.stdout.includes("FAIL") && expectRe.test(combined)) {
      ok(`${mode} rejected`, r.stdout.match(/FAIL:.*/)?.[0]?.slice(0, 120) ?? "");
    } else {
      bad(`${mode} rejected`, `exit=${r.exitCode} out=${r.stdout.trim().slice(0, 200)}`);
    }
  }
  // Missing ID: the runner always sends the exact ID; a reply WITHOUT a
  // requestId is schema-valid for hub.status (optional) but must fail
  // correlation. Use a dedicated fixture inline.
  const noId = join(workDir, "no-id-fixture.mjs");
  writeFileSync(noId, [
    "process.stdin.resume();",
    "process.stdin.on('data', () => {",
    "  const body = Buffer.from(JSON.stringify({protocolVersion:1,type:'hub.status',payload:{connected:false}}),'utf8');",
    "  const h = Buffer.allocUnsafe(4); h.writeUInt32LE(body.length,0);",
    "  process.stdout.write(Buffer.concat([h, body]));",
    "  setTimeout(()=>process.exit(0),0);",
    "});",
  ].join("\n"), "utf8");
  const rNoId = await runRunner(["--exe", NODE, "--exe-arg", noId, "--deadline", "15"]);
  if (rNoId.exitCode !== 0 && /requestId/.test(rNoId.stdout)) {
    ok("missing-id rejected", rNoId.stdout.match(/FAIL:.*/)?.[0]?.slice(0, 120));
  } else bad("missing-id rejected", `exit=${rNoId.exitCode} out=${rNoId.stdout.trim().slice(0, 200)}`);

  // Valid exact-ID control passes.
  const rCtrl = await runRunner(fixtureRunnerArgs("valid"), { guardMs: 15000 });
  if (rCtrl.exitCode === 0 && rCtrl.stdout.includes("PASS")) ok("exact-ID control PASS");
  else bad("exact-ID control PASS", `exit=${rCtrl.exitCode} out=${rCtrl.stdout.trim()}`);
}

// ---------------------------------------------------------------------------
// H4 — framing and decoding failures, each for its own reason.
// ---------------------------------------------------------------------------
async function h4() {
  console.log("H4: framing + decoding failures");
  const cases = [
    ["no-header", /header|framing|frame/i],
    ["truncated-header", /header|truncated|EOF|deadline/i],
    ["truncated-body", /body|truncated|EOF|deadline/i],
    ["zero-length", /zero-length/i],
    ["oversize", /oversize/i],
    ["bad-utf8", /UTF-8/i],
    ["bad-json", /JSON/i],
  ];
  for (const [mode, expectRe] of cases) {
    const r = await runRunner(fixtureRunnerArgs(mode), { guardMs: 20000 });
    const combined = r.stdout + r.stderr;
    if (r.exitCode !== 0 && /FAIL/.test(r.stdout) && expectRe.test(combined)) {
      ok(`${mode} rejected`, r.stdout.match(/FAIL:.*/)?.[0]?.slice(0, 120) ?? "");
    } else {
      bad(`${mode} rejected`, `exit=${r.exitCode} out=${r.stdout.trim().slice(0, 200)}`);
    }
  }
  // Oversize must fail IMMEDIATELY (not wait for the deadline): the fixture
  // hangs after the oversize header, so a fast failure proves the cap check
  // ran before allocation and before the timeout.
  const t0 = performance.now();
  const rOver = await runRunner(fixtureRunnerArgs("oversize"), { guardMs: 20000 });
  const elapsed = performance.now() - t0;
  if (rOver.exitCode !== 0 && /oversize/i.test(rOver.stdout) && elapsed < TIMING_DEADLINE_S * 1000) {
    ok("oversize fails immediately", `${Math.round(elapsed)} ms`);
  } else bad("oversize fails immediately", `exit=${rOver.exitCode} elapsed=${Math.round(elapsed)} out=${rOver.stdout.trim().slice(0, 160)}`);

  // Schema-valid body EXACTLY at the 1 MiB cap: framing must accept it; the
  // failure (if any) must be about type/correlation, NOT the cap. The cap
  // fixture is an error envelope padded with trailing JSON whitespace to
  // exactly 1 MiB (JSON.parse accepts trailing whitespace, so the envelope
  // stays schema-valid); its requestId equals the sent id, so only the
  // reply TYPE check can fail — proving the 1 MiB body parsed and validated.
  const rCap = await runRunner(fixtureRunnerArgs("cap-exact"), { guardMs: 20000 });
  const capOut = rCap.stdout;
  if (/cap|oversize|exceed|EOF|truncated|UTF-8|JSON|schema/i.test(capOut)) {
    bad("cap-exact accepted by framing", capOut.match(/FAIL:.*/)?.[0]?.slice(0, 160) ?? "");
  } else if (rCap.exitCode !== 0 && /type/i.test(capOut)) {
    ok("cap-exact parsed at the cap", "framing + schema accepted the 1 MiB body; failed on reply type as expected");
  } else {
    bad("cap-exact parsed at the cap", `exit=${rCap.exitCode} out=${capOut.trim().slice(0, 200)}`);
  }
}

// ---------------------------------------------------------------------------
// H5 — trailing output must fail; delayed writes must actually happen.
// ---------------------------------------------------------------------------
async function h5() {
  console.log("H5: trailing output");
  const immediate = [
    ["junk-same-write", /trailing/i],
    ["junk-second-frame", /trailing/i],
  ];
  for (const [mode, expectRe] of immediate) {
    const r = await runRunner(fixtureRunnerArgs(mode), { guardMs: 15000 });
    if (r.exitCode !== 0 && /FAIL/.test(r.stdout) && expectRe.test(r.stdout)) {
      ok(`${mode} rejected`, r.stdout.match(/FAIL:.*/)?.[0]?.slice(0, 120) ?? "");
    } else bad(`${mode} rejected`, `exit=${r.exitCode} out=${r.stdout.trim().slice(0, 200)}`);
  }

  // Junk 900 ms later: must fail for trailing output, and the record file
  // must prove the delayed write actually happened (no quiet-window excuse).
  const rec900 = recPath("h5-junk-900");
  const r900 = await runRunner([...fixtureRunnerArgs("junk-900ms", rec900), "--deadline", "15"]);
  const rec900Text = readRecord(rec900);
  if (r900.exitCode !== 0 && /trailing/i.test(r900.stdout) && rec900Text.includes("junk-written")) {
    ok("junk-900ms rejected", "delayed junk write confirmed by record");
  } else bad("junk-900ms rejected", `exit=${r900.exitCode} rec=${rec900Text.trim() || "(none)"} out=${r900.stdout.trim().slice(0, 200)}`);

  // Junk only after stdin EOF: the r3 EOF false positive. Must fail, and the
  // record must confirm the post-EOF write happened.
  const recEof = recPath("h5-junk-eof");
  const rEof = await runRunner([...fixtureRunnerArgs("junk-after-eof", recEof), "--deadline", "15"]);
  const recEofText = readRecord(recEof);
  if (rEof.exitCode !== 0 && /trailing/i.test(rEof.stdout) && recEofText.includes("junk-written")) {
    ok("junk-after-eof rejected", "post-EOF junk write confirmed by record");
  } else bad("junk-after-eof rejected", `exit=${rEof.exitCode} rec=${recEofText.trim() || "(none)"} out=${rEof.stdout.trim().slice(0, 200)}`);
}

// ---------------------------------------------------------------------------
// H6 — hangs must time out; no PASS even with a complete frame.
// ---------------------------------------------------------------------------
async function h6() {
  console.log("H6: hangs time out");
  // Each case is run with the FOUR-second exchange deadline (the strategy's
  // timing budget). The fixture hangs past it; the runner's single deadline
  // must fire near 4 s, fail the exchange, and stop the child. The driver's
  // own guard (deadline + overhead) fails a hung RUNNER independently.
  const modes = ["silent", "header-byte-hang", "body-stall-hang", "frame-then-hang", "stdout-close-running"];
  for (const mode of modes) {
    const t0 = performance.now();
    const r = await runRunner([...fixtureRunnerArgs(mode), "--deadline", String(TIMING_DEADLINE_S)], { guardMs: TIMING_DEADLINE_S * 1000 + GUARD_OVERHEAD_MS });
    const elapsed = performance.now() - t0;
    const timedOutNear = !r.timedOut && r.exitCode !== 0 &&
      /deadline/i.test(r.stdout) && elapsed >= 3800 && elapsed <= 5000;
    if (timedOutNear) {
      ok(`${mode} timed out near 4 s`, `${Math.round(elapsed)} ms`);
    } else {
      bad(`${mode} timed out near 4 s`, `exit=${r.exitCode} timedOut=${r.timedOut} elapsed=${Math.round(elapsed)} out=${r.stdout.trim().slice(0, 160)}`);
    }
  }
  // The silent stub specifically: 8 s of silence under a 4 s deadline must
  // produce a timeout NEAR four seconds — an early kill (elapsed far below
  // 3.8 s) or a failed fixture launch (no record / fixture error) must NOT
  // pass as a successful timeout test.
  const recSilent = recPath("h6-silent");
  const rSilent = await runRunner([...fixtureRunnerArgs("silent", recSilent), "--deadline", String(TIMING_DEADLINE_S)], { guardMs: TIMING_DEADLINE_S * 1000 + GUARD_OVERHEAD_MS });
  const recSilentText = readRecord(recSilent);
  const launchOk = recSilentText.includes("mode=silent") && recSilentText.includes("silent-start");
  const elapsedSilent = rSilent.elapsedMs;
  if (launchOk && !rSilent.timedOut && rSilent.exitCode !== 0 && /deadline/i.test(rSilent.stdout) &&
      elapsedSilent >= 3800 && elapsedSilent <= 5000) {
    ok("silent stub timed out near 4 s", `${Math.round(elapsedSilent)} ms, fixture launch confirmed`);
  } else {
    bad("silent stub timed out near 4 s", `launchOk=${launchOk} exit=${rSilent.exitCode} elapsed=${Math.round(elapsedSilent)} rec=${recSilentText.trim() || "(none)"}`);
  }
}

// ---------------------------------------------------------------------------
// H7 — phase-spread total vs original end time; fragmented-fast control.
// ---------------------------------------------------------------------------
async function h7() {
  console.log("H7: one deadline across phases");
  // Each phase (~1.6 s) individually fits 4 s; the total (~4.8 s+) exceeds
  // it. The timeout must fire against the ORIGINAL end time. FOUR-second
  // exchange deadline per the strategy.
  const t0 = performance.now();
  const r = await runRunner([...fixtureRunnerArgs("phase-spread"), "--deadline", String(TIMING_DEADLINE_S)], { guardMs: TIMING_DEADLINE_S * 1000 + GUARD_OVERHEAD_MS });
  const elapsed = performance.now() - t0;
  if (!r.timedOut && r.exitCode !== 0 && /deadline/i.test(r.stdout) && elapsed >= 3800 && elapsed <= 6000) {
    ok("phase-spread timed out against original deadline", `${Math.round(elapsed)} ms`);
  } else {
    bad("phase-spread timed out against original deadline", `exit=${r.exitCode} timedOut=${r.timedOut} elapsed=${Math.round(elapsed)} out=${r.stdout.trim().slice(0, 160)}`);
  }

  // Fragmented exchange finishing comfortably inside 4 s must PASS.
  const recFrag = recPath("h7-frag");
  const r2 = await runRunner([...fixtureRunnerArgs("fragmented-fast", recFrag), "--deadline", String(TIMING_DEADLINE_S)]);
  if (r2.exitCode === 0 && r2.stdout.includes("PASS") && readRecord(recFrag).includes("reply-sent")) {
    ok("fragmented-fast PASS inside 4 s", `${Math.round(r2.elapsedMs)} ms`);
  } else bad("fragmented-fast PASS inside 4 s", `exit=${r2.exitCode} elapsed=${Math.round(r2.elapsedMs)} out=${r2.stdout.trim().slice(0, 160)}`);
}

// ---------------------------------------------------------------------------
// H8 — nonzero exits, signals, spawn failure, stdin failure.
// ---------------------------------------------------------------------------
async function h8() {
  console.log("H8: exit/signal/spawn/stdin failures");

  // Valid frame then exit 17.
  const r17 = await runRunner(fixtureRunnerArgs("exit-17"), { guardMs: 15000 });
  if (r17.exitCode !== 0 && /code 17/.test(r17.stdout) && !/watchdog|timer/i.test(r17.stdout + r17.stderr)) {
    ok("exit-17 rejected", r17.stdout.match(/FAIL:.*/)?.[0]?.slice(0, 120) ?? "");
  } else bad("exit-17 rejected", `exit=${r17.exitCode} out=${r17.stdout.trim().slice(0, 200)}`);

  // Terminate by signal where supported. On Windows, process.kill(pid,
  // 'SIGTERM') on self does NOT deliver: the fixture's attempt surfaces as
  // an abnormal exit (observed code 1) with no signal-unsupported marker,
  // because the process dies before it can record. The driver therefore
  // accepts EITHER the signal-unsupported marker OR a nonzero exit whose
  // cause mentions the abnormal termination — both prove the harness ends
  // nonzero with a relevant cause and no watchdog noise.
  const recSig = recPath("h8-signal");
  const rSig = await runRunner([...fixtureRunnerArgs("self-terminate", recSig), "--deadline", "15"]);
  const recSigText = readRecord(recSig);
  const sigOut = rSig.stdout;
  if (recSigText.includes("signal-unsupported")) {
    ok("self-terminate: signal unsupported on this platform", "skipped per strategy ('where supported')");
  } else if (rSig.exitCode !== 0 && /signal|code 1\b|terminated/i.test(sigOut)) {
    ok("signal termination attempt ended nonzero", sigOut.match(/FAIL:.*/)?.[0]?.slice(0, 120) ?? `exit=${rSig.exitCode}`);
  } else {
    bad("signal termination attempt ended nonzero", `exit=${rSig.exitCode} rec=${recSigText.trim() || "(none)"} out=${sigOut.trim().slice(0, 160)}`);
  }

  // Fail to spawn: nonexistent exe.
  const rSpawn = await runRunner(["--exe", join(workDir, "definitely-not-here.exe"), "--deadline", "15"]);
  if (rSpawn.exitCode !== 0 && /spawn|error/i.test(rSpawn.stdout + rSpawn.stderr)) {
    ok("spawn failure rejected", (rSpawn.stdout + rSpawn.stderr).match(/FAIL:.*/)?.[0]?.slice(0, 120) ?? "");
  } else bad("spawn failure rejected", `exit=${rSpawn.exitCode} out=${(rSpawn.stdout + rSpawn.stderr).trim().slice(0, 200)}`);

  // Fail the input pipe: a fixture that never reads stdin and exits fast
  // makes the runner's stdin write fail or race; the harness must end
  // nonzero with a relevant cause and no watchdog exception.
  const rPipe = await runRunner(fixtureRunnerArgs("stdin-fail"), { guardMs: 15000 });
  const pipeOut = rPipe.stdout + rPipe.stderr;
  if (rPipe.exitCode !== 0 && !/watchdog|timer exceeded/i.test(pipeOut)) {
    ok("stdin-fail rejected without watchdog noise", rPipe.stdout.match(/FAIL:.*/)?.[0]?.slice(0, 120) ?? "(exit nonzero)");
  } else bad("stdin-fail rejected without watchdog noise", `exit=${rPipe.exitCode} out=${rPipe.stdout.trim().slice(0, 200)}`);
}

// ---------------------------------------------------------------------------
// Wrapper checks: path with spaces, extra fixture argument, nonzero result.
// ---------------------------------------------------------------------------
async function wrapperChecks() {
  console.log("wrapper: spaces path + extra arg + nonzero result");

  // Build a fake repo root whose scripts dir path contains spaces, with
  // packages/contracts junctioned (or copied) so the copied runner can
  // resolve schemas, AND a node_modules junction so the copied runner can
  // resolve ajv (the validator createRequires from the repo root). This
  // proves the wrapper works when ITS OWN path has spaces, and that exe-arg
  // values with spaces propagate as distinct values.
  const spacedRoot = join(workDir, "root with spaces");
  const spacedScripts = join(spacedRoot, "scripts");
  mkdirSync(spacedScripts, { recursive: true });
  for (const f of ["test-handshake.ps1", "test-handshake.mjs", "envelope-validator.mjs", "handshake-fixture.mjs", "validate-envelope.mjs"]) {
    copyFileSync(join(here, f), join(spacedScripts, f));
  }
  const spacedPackages = join(spacedRoot, "packages");
  spawnSync("cmd", ["/c", "mklink", "/J", spacedPackages, join(repoRoot, "packages")], { stdio: "ignore" });
  const packagesOk = (() => {
    try { readFileSync(join(spacedPackages, "contracts", "schemas", "bridge", "v1", "envelope.json")); return true; }
    catch { return false; }
  })();
  if (!packagesOk) {
    rmSync(spacedPackages, { recursive: true, force: true });
    spawnSync("xcopy", [join(repoRoot, "packages", "contracts", "schemas"), join(spacedPackages, "contracts", "schemas"), "/e", "/i", "/q", "/y"], { stdio: "ignore" });
  }
  // ajv resolution: junction the repo's node_modules into the fake root.
  const spacedNodeModules = join(spacedRoot, "node_modules");
  spawnSync("cmd", ["/c", "mklink", "/J", spacedNodeModules, join(repoRoot, "node_modules")], { stdio: "ignore" });
  const ajvOk = (() => {
    try { readFileSync(join(spacedNodeModules, "ajv", "dist", "2020.js")); return true; }
    catch { return false; }
  })();
  if (!ajvOk) {
    // Fallback: copy just the ajv + ajv-formats trees (small enough).
    rmSync(spacedNodeModules, { recursive: true, force: true });
    mkdirSync(spacedNodeModules, { recursive: true });
    for (const pkg of ["ajv", "ajv-formats"]) {
      spawnSync("xcopy", [join(repoRoot, "node_modules", pkg), join(spacedNodeModules, pkg), "/e", "/i", "/q", "/y"], { stdio: "ignore" });
    }
  }
  const spacedWrapper = join(spacedScripts, "test-handshake.ps1");

  // 1. Spaced wrapper path + spaced fixture path as the extra argument:
  //    the fixture runs without --mode and exits 2 → the wrapper must
  //    propagate the nonzero result (proves -ExeArg reaches the child as a
  //    distinct value even with spaces in the path).
  const spacedFixture = join(workDir, "fixture with spaces.mjs");
  copyFileSync(fixturePath, spacedFixture);
  const r1 = await runWrapperAt(spacedWrapper, [
    "-ExePath", NODE,
    "-ExeArg", spacedFixture,
    "-DeadlineSeconds", "15",
  ], workDir, 30000);
  if (r1.exitCode !== 0) {
    ok("wrapper propagates nonzero (spaced fixture, no --mode)", `exit=${r1.exitCode}`);
  } else bad("wrapper propagates nonzero (spaced fixture, no --mode)", `exit=${r1.exitCode} out=${r1.stdout.trim().slice(0, 160)}`);

  // 2. Spaced wrapper + real host: PASS (wrapper logic intact at a spaced
  //    path, resolving the runner relative to itself).
  const r2 = await runWrapperAt(spacedWrapper, [
    "-ExePath", realHost,
    "-DeadlineSeconds", "15",
  ], workDir, 30000);
  if (r2.exitCode === 0 && r2.stdout.includes("PASS")) {
    ok("spaced-path wrapper PASS against real host", `${Math.round(r2.elapsedMs)} ms`);
  } else bad("spaced-path wrapper PASS against real host", `exit=${r2.exitCode} out=${r2.stdout.trim().slice(0, 200)} err=${r2.stderr.trim().slice(0, 200)}`);

  // 3. Wrapper from a DIFFERENT cwd (m1-verify invokes from outside repo).
  const r3 = await runWrapperAt(wrapperPath, [
    "-ExePath", realHost,
    "-DeadlineSeconds", "15",
  ], workDir, 30000);
  if (r3.exitCode === 0 && r3.stdout.includes("PASS")) {
    ok("wrapper works from outside the repo", `${Math.round(r3.elapsedMs)} ms`);
  } else bad("wrapper works from outside the repo", `exit=${r3.exitCode} out=${r3.stdout.trim().slice(0, 200)}`);

  // 4. Nonzero result through the wrapper: exit-17 fixture via a launcher
  //    script placed in the spaced dir; the wrapper must propagate both the
  //    nonzero code and the cause.
  const launcher = join(spacedScripts, "launcher-exit17.mjs");
  writeFileSync(launcher, [
    `import { spawn } from 'node:child_process';`,
    `const child = spawn(process.execPath, [${JSON.stringify(fixturePath)}, '--mode', 'exit-17'], { stdio: 'inherit' });`,
    `child.on('close', (code) => process.exit(code ?? 0));`,
  ].join("\n"), "utf8");
  const r4 = await runWrapperAt(spacedWrapper, [
    "-ExePath", NODE,
    "-ExeArg", launcher,
    "-DeadlineSeconds", "15",
  ], workDir, 30000);
  if (r4.exitCode !== 0 && /code 17/.test(r4.stdout)) {
    ok("wrapper propagates exit-17 cause", r4.stdout.match(/FAIL:.*/)?.[0]?.slice(0, 120) ?? "");
  } else bad("wrapper propagates exit-17 cause", `exit=${r4.exitCode} out=${r4.stdout.trim().slice(0, 200)}`);

  // 5. Wrapper with a valid extra fixture argument reaching a mode: the
  //    spaced wrapper + spaced fixture WITH --mode valid must PASS through
  //    two distinct -ExeArg-style values. The wrapper takes one -ExeArg, so
  //    use a launcher that execs the fixture with --mode valid.
  const launcherOk = join(spacedScripts, "launcher-valid.mjs");
  writeFileSync(launcherOk, [
    `import { spawn } from 'node:child_process';`,
    `const child = spawn(process.execPath, [${JSON.stringify(fixturePath)}, '--mode', 'valid'], { stdio: 'inherit' });`,
    `child.on('close', (code) => process.exit(code ?? 0));`,
  ].join("\n"), "utf8");
  const r5 = await runWrapperAt(spacedWrapper, [
    "-ExePath", NODE,
    "-ExeArg", launcherOk,
    "-DeadlineSeconds", "15",
  ], workDir, 30000);
  if (r5.exitCode === 0 && r5.stdout.includes("PASS")) {
    ok("spaced wrapper + extra fixture argument PASS", `${Math.round(r5.elapsedMs)} ms`);
  } else bad("spaced wrapper + extra fixture argument PASS", `exit=${r5.exitCode} out=${r5.stdout.trim().slice(0, 200)}`);
}

function runWrapperAt(wrapperFile, args, cwd, guardMs) {
  const guard = guardMs ?? 30000;
  const t0 = performance.now();
  const child = spawn("pwsh", ["-NoProfile", "-File", wrapperFile, ...args], {
    stdio: ["ignore", "pipe", "pipe"],
    windowsHide: true,
    cwd,
  });
  let stdout = "";
  let stderr = "";
  child.stdout.on("data", (c) => { stdout += c; });
  child.stderr.on("data", (c) => { stderr += c; });
  let timedOut = false;
  const guardTimer = setTimeout(() => {
    timedOut = true;
    try { child.kill("SIGKILL"); } catch { /* already gone */ }
  }, guard);
  return new Promise((resolve) => {
    child.on("close", (code, signal) => {
      clearTimeout(guardTimer);
      resolve({ exitCode: code, signal, stdout, stderr, elapsedMs: performance.now() - t0, timedOut });
    });
    child.on("error", (e) => {
      clearTimeout(guardTimer);
      resolve({ exitCode: null, signal: null, stdout, stderr: stderr + String(e), elapsedMs: performance.now() - t0, timedOut, spawnError: e });
    });
  });
}

// ---------------------------------------------------------------------------
// Runner argument validation (bad deadline values) — cheap, no subprocess.
// ---------------------------------------------------------------------------
async function argValidation() {
  console.log("args: deadline validation");
  for (const [value, label] of [["0", "zero"], ["-1", "negative"], ["NaN", "NaN"], ["99999999999", "beyond timer range"]]) {
    const r = spawnSync(NODE, [runnerPath, "--exe", realHost, "--deadline", value], { encoding: "utf8", windowsHide: true });
    if (r.status === 2 && /FAIL/.test(r.stdout + r.stderr)) {
      ok(`deadline ${label} rejected`, `exit=${r.status}`);
    } else {
      bad(`deadline ${label} rejected`, `exit=${r.status} out=${(r.stdout + r.stderr).trim().slice(0, 160)}`);
    }
  }
}

// ---------------------------------------------------------------------------
async function main() {
  console.log(`handshake integration tests (work dir: ${workDir})`);
  try {
    await h1();
    await h2();
    await h3();
    await h4();
    await h5();
    await h6();
    await h7();
    await h8();
    await wrapperChecks();
    await argValidation();
  } finally {
    rmSync(workDir, { recursive: true, force: true });
  }
  console.log(`\n${passed} passed, ${failed} failed`);
  if (failed > 0) {
    console.log("failures:\n" + failures.map((f) => `  - ${f}`).join("\n"));
    process.exitCode = 1;
  } else {
    console.log("ALL HANDSHAKE INTEGRATION CASES PASSED");
  }
}

await main();

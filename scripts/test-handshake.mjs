/**
 * M1 exit criterion (issue 13 r4): prove ONE complete Chrome-to-host handshake
 * under ONE deadline, per plan/reviews/m1-fix-strategy-r4.md #13.
 *
 * Replaces the old PowerShell implementation (thin wrapper kept at
 * scripts/test-handshake.ps1). The whole exchange — send + stdin close,
 * header, body, real stdout EOF, clean child exit — is covered by a SINGLE
 * monotonic deadline computed once via performance.now() immediately before
 * spawning, armed as ONE setTimeout that stays active until the final
 * verdict. No per-step budgets, no watchdog timer with mixed units (the r3
 * bug: an integer 4000 was treated as TICKS and fired in 9 ms).
 *
 * Protocol (identical in both directions, crates/native-host/src/framing.rs):
 *   4-byte little-endian body length + UTF-8 JSON of one bridge v1 envelope.
 *
 * PASS requires ALL of:
 *   - one complete frame parsed incrementally across arbitrary chunks
 *     (length > 0 and <= MAX_OUTBOUND_MESSAGE_BYTES, checked BEFORE
 *     allocation; EOF during header or body fails; ANY trailing byte fails);
 *   - stdout reaches real 'end' (EOF) — not merely "a frame arrived";
 *   - the body decodes with fatal UTF-8, parses as JSON once, and validates
 *     against the COMPLETE bridge v1 envelope schema (shared validator);
 *   - reply.type === "hub.status" and reply.payload.requestId === sentId by
 *     EXACT ordinal === (no trimming, normalization, case folding or locale
 *     comparison — the r3 U+00AD bug);
 *   - child 'close' with code === 0 and signal === null;
 *   - time remaining at every recheck point (after sync validation, before
 *     PASS).
 * A disconnected (connected:false) schema-valid hub is an expected M1 result.
 *
 * Usage:
 *   node scripts/test-handshake.mjs [--exe <path>] [--deadline <seconds>]
 *                                   [--exe-arg <value>]...
 * Defaults: exe = <repo>/target/release/clipperfeed-native-host.exe,
 *           deadline = 15 s. --exe-arg may repeat; values are passed to the
 *           child as distinct arguments (no shell).
 * Exit code: 0 on PASS, 1 on FAIL, 2 on bad arguments. One concise cause is
 * printed; payloads are never dumped.
 */
import { spawn } from "node:child_process";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath, pathToFileURL } from "node:url";
import { validateBridgeEnvelope, formatSchemaErrors } from "./envelope-validator.mjs";

const here = dirname(fileURLToPath(import.meta.url));
const repoRoot = join(here, "..");

// Mirror of MAX_OUTBOUND_MESSAGE_BYTES in crates/native-host/src/framing.rs.
// Checked BEFORE any allocation (issue 13 r4 step 5).
const MAX_OUTBOUND_MESSAGE_BYTES = 1024 * 1024;

const SENT_ID = "m1-handshake-1";
const EXPECTED_TYPE = "hub.status";
const REQUEST = JSON.stringify({
  protocolVersion: 1,
  type: "status",
  payload: { requestId: SENT_ID, client: "extension" },
});

// --- argument parsing --------------------------------------------------------
function parseArgs(argv) {
  let exe = join(repoRoot, "target", "release", "clipperfeed-native-host.exe");
  let deadlineSeconds = 15;
  const exeArgs = [];
  for (let i = 0; i < argv.length; i++) {
    switch (argv[i]) {
      case "--exe": exe = argv[++i]; break;
      case "--deadline": deadlineSeconds = Number(argv[++i]); break;
      case "--exe-arg": exeArgs.push(argv[++i]); break;
      default:
        console.error(`FAIL: unknown argument '${argv[i]}'`);
        process.exit(2);
    }
  }
  // Positive finite timeout within the timer's supported range (issue 13 r4
  // step 3). setTimeout ms must be a positive 32-bit-range integer.
  if (!Number.isFinite(deadlineSeconds) || deadlineSeconds <= 0) {
    console.error("FAIL: --deadline must be a positive finite number of seconds");
    process.exit(2);
  }
  const deadlineMs = deadlineSeconds * 1000;
  if (!Number.isSafeInteger(deadlineMs) || deadlineMs > 2 ** 31 - 1) {
    console.error("FAIL: --deadline exceeds the supported timer range (max ~2147483 seconds)");
    process.exit(2);
  }
  return { exe: resolve(exe), deadlineSeconds, deadlineMs: Math.round(deadlineMs), exeArgs };
}

// --- incremental frame parser ------------------------------------------------
// Feeds arbitrary chunks; states: header (4 bytes) -> body (len bytes) ->
// trailing (any byte fails). EOF before a complete frame fails. Oversize and
// zero length are rejected BEFORE allocating the body buffer.
function createFrameParser(onComplete, onTrailing) {
  let state = "header";
  let header = [];
  let headerGot = 0;
  let bodyLen = 0;
  let body = [];
  let bodyGot = 0;

  return {
    feed(chunk) {
      let i = 0;
      while (i < chunk.length) {
        if (state === "header") {
          const need = 4 - headerGot;
          const take = Math.min(need, chunk.length - i);
          header.push(chunk.subarray(i, i + take));
          headerGot += take;
          i += take;
          if (headerGot === 4) {
            bodyLen = Buffer.concat(header).readUInt32LE(0);
            header = [];
            if (bodyLen === 0) {
              onComplete(null, "zero-length reply frame");
              return;
            }
            if (bodyLen > MAX_OUTBOUND_MESSAGE_BYTES) {
              // Reject BEFORE allocation (issue 13 r4 step 5).
              onComplete(null, `oversize reply frame: declared ${bodyLen} bytes > ${MAX_OUTBOUND_MESSAGE_BYTES} cap`);
              return;
            }
            state = "body";
          }
        } else if (state === "body") {
          const need = bodyLen - bodyGot;
          const take = Math.min(need, chunk.length - i);
          body.push(chunk.subarray(i, i + take));
          bodyGot += take;
          i += take;
          if (bodyGot === bodyLen) {
            state = "trailing";
            onComplete(Buffer.concat(body), null);
          }
        } else {
          // trailing: any additional byte fails (same chunk or later).
          onTrailing(chunk.length - i);
          return;
        }
      }
    },
    eof() {
      if (state === "header") return "EOF during reply header (truncated frame)";
      if (state === "body") return `EOF during reply body (${bodyGot}/${bodyLen} bytes)`;
      return null; // complete frame or clean empty exchange (checked by caller)
    },
  };
}

// --- the exchange ------------------------------------------------------------
export function runHandshake({ exe, deadlineMs, exeArgs = [] }) {
  return new Promise((resolvePromise) => {
    const t0 = performance.now();
    const timeLeft = () => deadlineMs - (performance.now() - t0);
    const timeUsed = () => performance.now() - t0;

    let finished = false;
    let verdict = null; // {ok, cause}
    let child = null;
    let timer = null;
    let stdoutEnded = false;
    let stderrTail = "";
    const STDERR_CAP = 4096; // bounded diagnostics only

    const frameParser = createFrameParser(
      (body, err) => {
        if (err) return finish(false, err);
        // Complete frame received — but the verdict is NOT made here: it
        // needs stdout EOF + child close + validation + time (issue 13 r4
        // step 7). Validate synchronously now; recheck time before PASS.
        try {
          const text = new TextDecoder("utf-8", { fatal: true }).decode(body);
          let reply;
          try {
            reply = JSON.parse(text);
          } catch (e) {
            return finish(false, `reply body is not valid JSON: ${e.message}`);
          }
          const result = validateBridgeEnvelope(reply);
          if (!result.valid) {
            return finish(false, `reply fails the bridge v1 envelope schema: ${formatSchemaErrors(result.errors, 3).join("; ")}`);
          }
          if (reply.type !== EXPECTED_TYPE) {
            return finish(false, `reply type '${String(reply.type)}' does not match expected '${EXPECTED_TYPE}' (ordinal)`);
          }
          if (reply.payload?.requestId !== SENT_ID) {
            return finish(false, `reply requestId does not match sent '${SENT_ID}' (ordinal equality)`);
          }
          frameValidated = true;
          maybeFinish();
        } catch (e) {
          // TextDecoder fatal: invalid UTF-8.
          finish(false, `reply body is not valid UTF-8: ${e.message}`);
        }
      },
      (extra) => finish(false, `trailing stdout after the reply frame: ${extra} extra byte(s) (frame-only stdout required)`)
    );
    let frameValidated = false;

    function elapsedOk() {
      if (timeLeft() <= 0) {
        finish(false, `exchange deadline (${deadlineMs} ms) exceeded after ${Math.round(timeUsed())} ms`);
        return false;
      }
      return true;
    }

    // The ONE guarded finish: owns the verdict and the exit code. Later
    // events can never reverse it.
    function finish(ok, cause) {
      if (finished) return;
      finished = true;
      verdict = { ok, cause: cause ?? null };
      if (timer) clearTimeout(timer);
      // Shut down local pipes so cleanup cannot wait indefinitely.
      try { child?.stdin?.destroy(); } catch { /* best effort */ }
      try { child?.stdout?.destroy(); } catch { /* best effort */ }
      try { child?.stderr?.destroy(); } catch { /* best effort */ }
      if (child && child.exitCode === null && child.signalCode === null) {
        try { child.kill(); } catch { /* best effort */ }
      }
      resolvePromise(verdict);
    }

    function maybeFinish() {
      // PASS only when everything has landed: validated frame + stdout EOF +
      // child close with clean exit + time remaining.
      if (!finished && frameValidated && stdoutEnded && closeSeen) {
        if (!elapsedOk()) return;
        finish(true, null);
      }
    }

    let closeSeen = false;

    // Spawn: argument array, no shell, hidden window on Windows, three pipes.
    // The exe path is resolved by the caller (CLI resolves relative to cwd);
    // a spawn failure here is reported as a failure, never thrown.
    try {
      child = spawn(exe, exeArgs, {
        stdio: ["pipe", "pipe", "pipe"],
        shell: false,
        windowsHide: true,
      });
    } catch (e) {
      return finish(false, `failed to spawn ${exe}: ${e.message}`);
    }

    // ONE monotonic deadline, armed immediately after spawn, active until the
    // final verdict. On timeout, record the failure BEFORE killing (step 7).
    timer = setTimeout(() => {
      finish(false, `exchange deadline (${deadlineMs} ms) exceeded after ${Math.round(timeUsed())} ms (child killed)`);
    }, deadlineMs);

    // Error handlers attached BEFORE any write (issue 13 r4 step 4).
    let writeDone = false;
    child.on("error", (e) => finish(false, `child process error: ${e.message}`));
    child.stdout.on("error", (e) => finish(false, `stdout stream error: ${e.message}`));
    child.stderr.on("error", () => { /* drained concurrently; errors ignored */ });
    child.stdin.on("error", (e) => {
      // A write failure (e.g. EPIPE when the child exits fast) only fails
      // the exchange when no reply frame was validated; otherwise the close
      // handler delivers the authoritative verdict.
      if (!finished && !writeDone && !frameValidated) {
        finish(false, `failed to write the status request to stdin: ${e.message}`);
      }
    });

    child.stdout.on("data", (chunk) => {
      frameParser.feed(chunk);
      // A trailing-byte failure inside feed() already finished the exchange.
    });
    child.stdout.on("end", () => {
      stdoutEnded = true;
      const eofErr = frameParser.eof();
      if (eofErr) return finish(false, eofErr);
      if (!frameValidated) {
        return finish(false, "empty exchange: stdout ended without a complete reply frame");
      }
      // Frame validated and stdout at EOF. The verdict still needs the
      // child close (clean exit) AND time remaining. If the child already
      // closed cleanly, decide now; otherwise wait for close.
      maybeFinish();
      // Safety: if the child close never arrives (e.g. stdout ended but the
      // process lingers), the deadline timer still owns the final verdict —
      // it fires and records the timeout failure before killing.
    });
    // stdout closed without normal end (destroyed pipe) fails (step 5).
    child.stdout.on("close", () => {
      if (!stdoutEnded && !finished) {
        finish(false, "stdout closed without a normal end");
      }
    });

    // Drain stderr concurrently, retaining only bounded diagnostics.
    child.stderr.on("data", (chunk) => {
      const s = chunk.toString("utf8");
      if (stderrTail.length + s.length > STDERR_CAP) {
        stderrTail = (stderrTail + s).slice(-STDERR_CAP);
      } else {
        stderrTail += s;
      }
    });

    child.on("close", (code, signal) => {
      closeSeen = true;
      if (finished) return; // verdict already owned
      // Non-clean exit fails even with a perfect frame (issue 13 r4 step 7).
      if (frameValidated && stdoutEnded) {
        if (signal !== null) {
          return finish(false, `child terminated by signal ${signal} (clean exit required)`);
        }
        if (code !== 0) {
          const tail = stderrTail.trim();
          return finish(false, `child exited with code ${code}${tail ? ` (stderr: ${tail.slice(-200)})` : ""}`);
        }
        return maybeFinish();
      }
      // Exit without a validated frame: the exchange failed or timed out
      // earlier; do not override an existing verdict, but if somehow no
      // verdict exists yet, fail with the exit reason.
      if (signal !== null) {
        return finish(false, `child terminated by signal ${signal} before a complete reply`);
      }
      if (code !== 0) {
        const tail = stderrTail.trim();
        return finish(false, `child exited with code ${code} before a complete reply${tail ? ` (stderr: ${tail.slice(-200)})` : ""}`);
      }
      // Child exited 0 without a complete validated frame. Do NOT declare a
      // verdict yet: stdout 'end' may still be pending (the OS pipe buffer
      // can hold the tail after the process exits). If stdout already ended
      // without a frame, that is a definitive failure; otherwise stdout end
      // (or the deadline) will deliver the final verdict.
      if (stdoutEnded) {
        return finish(false, "child exited before the reply exchange completed");
      }
    });

    // Encode once; prefix the byte length; send once via stdin.end(frame).
    const bodyBytes = Buffer.from(REQUEST, "utf8");
    const frame = Buffer.allocUnsafe(4 + bodyBytes.length);
    frame.writeUInt32LE(bodyBytes.length, 0);
    bodyBytes.copy(frame, 4);

    // Recheck elapsed time immediately before the write phase (the spawn +
    // schema compile happened inside the same single budget).
    if (!elapsedOk()) return;

    child.stdin.end(frame, (err) => {
      writeDone = true;
      if (err) {
        // Write failure is only fatal if no reply frame was validated;
        // EPIPE on a fast-exiting child surfaces via close otherwise.
        if (finished) return;
        if (!frameValidated) {
          finish(false, `failed to write the status request to stdin: ${err.message}`);
        }
      }
    });
  });
}
// --- CLI ---------------------------------------------------------------------
async function main() {
  const args = parseArgs(process.argv.slice(2));
  console.log(`host exe: ${args.exe}`);
  console.log(`deadline: ${args.deadlineSeconds} s`);
  const t0 = performance.now();
  const verdict = await runHandshake(args);
  const elapsed = Math.round(performance.now() - t0);
  if (verdict.ok) {
    console.log(`PASS: status round trip over native messaging framing (schema-validated, ordinal correlation, frame-only stdout, real EOF, clean exit) in ${elapsed} ms`);
    process.exitCode = 0;
  } else {
    console.log(`FAIL: ${verdict.cause}`);
    process.exitCode = 1;
  }
}

const isMain = process.argv[1] &&
  import.meta.url === pathToFileURL(process.argv[1]).href;
if (isMain) await main();

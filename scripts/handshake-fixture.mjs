/**
 * Handshake test fixture (issue 13 r4): a stub native host with explicit
 * modes used by scripts/test-handshake-tests.mjs to prove the runner's
 * behaviour end to end (strategy #13 executable integration proof H1-H8).
 *
 * The fixture ALWAYS parses and verifies the real outbound frame (4-byte
 * little-endian length + UTF-8 JSON envelope). Timing and completed-write
 * facts are recorded in a SEPARATE test channel: a temp file whose path is
 * given by --record <path>. NOTHING is ever written to protocol stdout
 * except the framed reply bytes a mode explicitly chooses.
 *
 * Usage:
 *   node scripts/handshake-fixture.mjs --mode <mode> [--record <path>]
 *
 * Modes (see test-handshake-tests.mjs for the expected outcome of each):
 *   valid                reply with the exact echoed envelope, exit 0
 *   delay-300            same reply after ~300 ms, exit 0
 *   wait-eof             read stdin to EOF, THEN reply, exit 0
 *   split-chunks         header 1+3 bytes, body dripped in small chunks
 *                        across chunk boundaries, large stderr first
 *   wrong-id-upper       reply requestId uppercased
 *   wrong-id-unrelated   reply requestId "m1-handshake-2"
 *   wrong-id-soft-hyphen reply requestId with U+00AD inserted
 *   wrong-type           schema-valid reply, wrong envelope type
 *   wrong-version        protocolVersion 2 (schema-invalid)
 *   invalid-disconnected disconnected payload carrying version (schema-invalid)
 *   no-header            raw JSON body with no length prefix
 *   truncated-header     2 header bytes then hang
 *   truncated-body       header + half the body then hang
 *   zero-length          header with length 0, then exit 0
 *   oversize             header declaring 1 MiB + 1 with no body
 *   bad-utf8             valid frame containing invalid UTF-8 bytes
 *   bad-json             valid frame containing malformed JSON
 *   cap-exact            schema-valid body exactly 1 MiB (error envelope)
 *   junk-same-write      valid frame + junk in the same write
 *   junk-second-frame    valid frame + a second full frame
 *   junk-900ms           valid frame, junk 900 ms later
 *   junk-after-eof       valid frame; junk written only after stdin EOF
 *   silent               stay silent for 8 s
 *   header-byte-hang     one header byte then hang
 *   body-stall-hang      header + half the body then hang
 *   frame-then-hang      valid frame then hang
 *   stdout-close-running valid frame, close stdout, keep running 8 s
 *   phase-spread         sleep before each phase so the total > 4 s
 *   fragmented-fast      whole exchange completed quickly
 *   exit-17              valid frame then exit 17
 *   self-terminate       valid frame then SIGTERM self (where supported)
 *   stdin-fail           never read stdin; write the reply immediately
 */
import { appendFileSync } from "node:fs";
import { setTimeout as delay } from "node:timers/promises";

const REQUEST_ID = "m1-handshake-1";

// --- argument parsing -----------------------------------------------------
const argv = process.argv.slice(2);
let mode = "";
let recordPath = "";
for (let i = 0; i < argv.length; i++) {
  if (argv[i] === "--mode") mode = argv[++i] ?? "";
  else if (argv[i] === "--record") recordPath = argv[++i] ?? "";
}
if (!mode) {
  process.stderr.write("fixture: --mode required\n");
  process.exit(2);
}

function record(line) {
  if (recordPath) {
    try {
      appendFileSync(recordPath, line + "\n", "utf8");
    } catch {
      // Recording must never break the exchange.
    }
  }
}

// --- frame helpers ----------------------------------------------------------
function frameOf(obj) {
  const body = Buffer.from(JSON.stringify(obj), "utf8");
  const header = Buffer.allocUnsafe(4);
  header.writeUInt32LE(body.length, 0);
  return Buffer.concat([header, body]);
}

// Parses and verifies the ACTUAL outbound frame the runner sent. Any parse
// failure is recorded and exits nonzero (a failed fixture launch must never
// pass as a successful timeout test).
function readRequestFrame() {
  return new Promise((resolve) => {
    const chunks = [];
    let header = null;
    let bodyLen = -1;
    let body = [];
    let bodyGot = 0;
    let done = false;
    const finish = (ok, why) => {
      if (done) return;
      done = true;
      if (!ok) {
        record(`frame-error: ${why}`);
        process.stderr.write(`fixture: frame error: ${why}\n`);
        process.exit(3);
      }
      resolve(Buffer.concat(body));
    };
    process.stdin.on("data", (chunk) => {
      chunks.push(chunk);
      let buf = Buffer.concat(chunks);
      chunks.length = 0;
      if (header === null) {
        if (buf.length < 4) {
          if (buf.length > 0) header = Buffer.from(buf); // partial header held
          return;
        }
        header = buf.subarray(0, 4);
        buf = buf.subarray(4);
        bodyLen = header.readUInt32LE(0);
        if (bodyLen === 0) {
          record("frame-error: zero-length request");
          process.exit(3);
        }
      }
      if (buf.length > 0) {
        body.push(buf);
        bodyGot += buf.length;
      }
      if (bodyLen > 0 && bodyGot >= bodyLen) {
        const all = Buffer.concat(body);
        if (all.length !== bodyLen) {
          finish(false, `body longer than declared (${all.length} > ${bodyLen})`);
          return;
        }
        let obj;
        try {
          obj = JSON.parse(all.toString("utf8"));
        } catch (e) {
          finish(false, `request body is not valid JSON: ${e.message}`);
          return;
        }
        if (obj?.type !== "status" || obj?.protocolVersion !== 1 ||
            obj?.payload?.requestId !== REQUEST_ID) {
          finish(false, "request is not the expected status envelope");
          return;
        }
        record("frame-verified");
        finish(true);
      }
    });
    process.stdin.on("end", () => finish(false, "stdin EOF before complete frame"));
    process.stdin.on("error", (e) => finish(false, `stdin error: ${e.message}`));
  });
}

// Builds the schema-valid hub.status reply echoing the request's id.
function statusReply(requestId = REQUEST_ID, extra = {}) {
  return {
    protocolVersion: 1,
    type: "hub.status",
    payload: { connected: false, requestId, ...extra },
  };
}

function writeReply(obj) {
  process.stdout.write(frameOf(obj));
}

// Sends the reply, records completion, then exits 0.
function complete(reply, exitCode = 0) {
  writeReply(reply);
  record("reply-sent");
  // Let the write flush before exiting; exit is what the runner waits on.
  setTimeout(() => process.exit(exitCode), 0).unref?.();
}

// --- mode implementations ---------------------------------------------------
async function main() {
  record(`mode=${mode}`);

  switch (mode) {
    case "valid": {
      await readRequestFrame();
      complete(statusReply());
      return;
    }
    case "delay-300": {
      await readRequestFrame();
      await delay(300);
      complete(statusReply());
      return;
    }
    case "wait-eof": {
      // Wait for the runner's stdin close BEFORE replying (proves EOF-driven
      // hosts still pass: close stdin immediately, then require EOF after).
      await new Promise((resolve) => {
        process.stdin.on("end", resolve);
        process.stdin.resume();
      });
      record("stdin-eof-seen");
      complete(statusReply());
      return;
    }
    case "split-chunks": {
      // Verify the frame with a chunked reader that mimics the raw stdin,
      // then: large stderr burst first (fills a pipe buffer; the runner must
      // drain concurrently or deadlock), THEN the reply in hostile fragments:
      // header 1+3 bytes, and the body dripped in 3-byte chunks that fall
      // mid-UTF-8-sequence. hub-status is additionalProperties:false so no
      // multibyte field can ride in a CORRELATED reply; the multibyte
      // DECODE path is covered by bad-utf8, and here the runner proves it
      // reassembles bytes across chunks (decoding per chunk would corrupt
      // any split sequence).
      await readRequestFrame();
      process.stderr.write("x".repeat(256 * 1024));
      const reply = statusReply();
      const body = Buffer.from(JSON.stringify(reply), "utf8");
      const h = Buffer.allocUnsafe(4);
      h.writeUInt32LE(body.length, 0);
      const full = Buffer.concat([h, body]);
      process.stdout.write(full.subarray(0, 1)); // header: 1 byte
      await delay(30);
      process.stdout.write(full.subarray(1, 4)); // header: remaining 3
      await delay(30);
      let i = 4;
      while (i < full.length) {
        const step = Math.min(3, full.length - i);
        process.stdout.write(full.subarray(i, i + step));
        i += step;
        await delay(15);
      }
      record("reply-sent");
      setTimeout(() => process.exit(0), 0).unref?.();
      return;
    }
    case "wrong-id-upper": {
      await readRequestFrame();
      complete(statusReply(REQUEST_ID.toUpperCase()));
      return;
    }
    case "wrong-id-unrelated": {
      await readRequestFrame();
      complete(statusReply("m1-handshake-2"));
      return;
    }
    case "wrong-id-soft-hyphen": {
      await readRequestFrame();
      // Insert U+00AD between "hand" and "shake" — visually identical.
      complete(statusReply("m1-hand\u00adshake-1"));
      return;
    }
    case "wrong-type": {
      await readRequestFrame();
      // Schema-valid envelope but the WRONG reply type: listDestinations
      // carries only requestId, so this payload is valid for that type.
      // The runner must fail on reply.type correlation, not on the schema.
      const reply = { protocolVersion: 1, type: "listDestinations", payload: { requestId: REQUEST_ID } };
      complete(reply);
      return;
    }
    case "wrong-version": {
      await readRequestFrame();
      const reply = statusReply();
      reply.protocolVersion = 2; // schema-invalid (const 1)
      complete(reply);
      return;
    }
    case "invalid-disconnected": {
      await readRequestFrame();
      // connected:false carrying version — schema-invalid per hub-status.
      complete(statusReply(REQUEST_ID, { version: "0.1.0" }));
      return;
    }
    case "no-header": {
      // Raw JSON body with NO length prefix. The runner reads the first 4
      // bytes as a header, so the JSON text is misinterpreted as a length —
      // it must fail for a framing reason (oversize/truncated/EOF), never
      // parse as a valid frame.
      const body = Buffer.from(JSON.stringify(statusReply()), "utf8");
      process.stdout.write(body);
      record("reply-sent");
      process.stdin.resume();
      setTimeout(() => process.exit(0), 0).unref?.();
      return;
    }
    case "truncated-header": {
      const h = Buffer.allocUnsafe(4);
      h.writeUInt32LE(10, 0);
      process.stdout.write(h.subarray(0, 2));
      record("partial-header-sent");
      process.stdin.resume();
      await new Promise(() => {}); // hang forever; runner must time out
      return;
    }
    case "truncated-body": {
      await readRequestFrame();
      const body = Buffer.from(JSON.stringify(statusReply()), "utf8");
      const h = Buffer.allocUnsafe(4);
      h.writeUInt32LE(body.length, 0);
      process.stdout.write(Buffer.concat([h, body.subarray(0, Math.floor(body.length / 2))]));
      record("partial-body-sent");
      process.stdin.resume();
      await new Promise(() => {}); // hang
      return;
    }
    case "zero-length": {
      await readRequestFrame();
      const h = Buffer.allocUnsafe(4);
      h.writeUInt32LE(0, 0);
      process.stdout.write(h);
      record("zero-header-sent");
      process.stdin.resume();
      setTimeout(() => process.exit(0), 0).unref?.();
      return;
    }
    case "oversize": {
      await readRequestFrame();
      const h = Buffer.allocUnsafe(4);
      h.writeUInt32LE(1024 * 1024 + 1, 0); // 1 MiB + 1 declared, no body
      process.stdout.write(h);
      record("oversize-header-sent");
      process.stdin.resume();
      await new Promise(() => {}); // hang; runner must fail immediately
      return;
    }
    case "bad-utf8": {
      await readRequestFrame();
      // A framed body containing invalid UTF-8 bytes (0xFF is never valid
      // UTF-8) inside what looks like a JSON string. Build the body so the
      // invalid bytes land inside the JSON text: take a valid envelope and
      // splice 0xFF into the middle of the requestId value.
      const json = JSON.stringify(statusReply());
      const cut = json.indexOf(REQUEST_ID) + 4; // inside the id string
      const body = Buffer.concat([
        Buffer.from(json.slice(0, cut), "utf8"),
        Buffer.from([0xff, 0xfe]),
        Buffer.from(json.slice(cut), "utf8"),
      ]);
      const h = Buffer.allocUnsafe(4);
      h.writeUInt32LE(body.length, 0);
      process.stdout.write(Buffer.concat([h, body]));
      record("reply-sent");
      process.stdin.resume();
      setTimeout(() => process.exit(0), 0).unref?.();
      return;
    }
    case "bad-json": {
      await readRequestFrame();
      const body = Buffer.from('{"protocolVersion":1,"type":"hub.status",', "utf8");
      const h = Buffer.allocUnsafe(4);
      h.writeUInt32LE(body.length, 0);
      process.stdout.write(Buffer.concat([h, body]));
      record("reply-sent");
      process.stdin.resume();
      setTimeout(() => process.exit(0), 0).unref?.();
      return;
    }
    case "cap-exact": {
      await readRequestFrame();
      // Schema-valid body exactly 1 MiB. No v1 payload field is unbounded
      // (hub-status: additionalProperties false; error.message maxLength
      // 1024), so a single envelope cannot reach 1 MiB with content alone.
      // The cap test proves FRAMING accepts a body exactly at the cap: the
      // body is a complete valid v1 envelope followed by trailing JSON
      // whitespace padded to exactly 1 MiB. JSON.parse accepts trailing
      // whitespace, so the envelope stays schema-valid and the parser must
      // accept the full 1 MiB body. The runner then fails it on reply TYPE
      // (not hub.status), which is the expected outcome here.
      const target = 1024 * 1024;
      const envelope = {
        protocolVersion: 1,
        type: "error",
        payload: { requestId: REQUEST_ID, error: { code: "internal", message: "cap-exact" } },
      };
      let json = JSON.stringify(envelope);
      const pad = target - Buffer.byteLength(json, "utf8");
      if (pad <= 0) {
        record(`cap-error: envelope already ${Buffer.byteLength(json)} bytes`);
        process.exit(3);
      }
      json += " ".repeat(pad);
      const body = Buffer.from(json, "utf8");
      if (body.length !== target) {
        record(`cap-error: computed ${body.length} != ${target}`);
        process.exit(3);
      }
      const h = Buffer.allocUnsafe(4);
      h.writeUInt32LE(body.length, 0);
      process.stdout.write(Buffer.concat([h, body]));
      record("reply-sent");
      process.stdin.resume();
      setTimeout(() => process.exit(0), 0).unref?.();
      return;
    }
    case "junk-same-write": {
      await readRequestFrame();
      const frame = frameOf(statusReply());
      process.stdout.write(Buffer.concat([frame, Buffer.from("junk", "utf8")]));
      record("reply-sent");
      process.stdin.resume();
      setTimeout(() => process.exit(0), 0).unref?.();
      return;
    }
    case "junk-second-frame": {
      await readRequestFrame();
      const frame = frameOf(statusReply());
      const second = frameOf({ protocolVersion: 1, type: "error", payload: { code: "internal_error", message: "x", id: REQUEST_ID } });
      process.stdout.write(Buffer.concat([frame, second]));
      record("reply-sent");
      process.stdin.resume();
      setTimeout(() => process.exit(0), 0).unref?.();
      return;
    }
    case "junk-900ms": {
      await readRequestFrame();
      writeReply(statusReply());
      record("reply-sent");
      // Keep the process ALIVE until the junk write lands: the runner must
      // still be consuming stdout when the junk arrives (a short quiet
      // window must not excuse it). The write itself is the proof. The
      // unref'd timer alone is NOT enough — with no other handle the event
      // loop can drain and the process exits before the write (observed),
      // so keep a ref'd stdin handle open until the junk lands.
      process.stdin.resume();
      await delay(900);
      record("junk-written");
      process.stdout.write(Buffer.from("junk", "utf8"));
      // Stay alive 300 ms more so the runner observes the bytes before any
      // exit could mask them.
      await delay(300);
      process.exit(0);
      return;
    }
    case "junk-after-eof": {
      // Reply immediately; write junk only AFTER the runner closes stdin.
      await readRequestFrame();
      writeReply(statusReply());
      record("reply-sent");
      const maybeWrite = async () => {
        record("junk-written");
        process.stdout.write(Buffer.from("junk", "utf8"));
        // Stay alive 300 ms so the runner observes the junk bytes.
        await delay(300);
        process.exit(0);
      };
      let fired = false;
      process.stdin.on("end", () => {
        if (fired) return;
        fired = true;
        maybeWrite();
      });
      process.stdin.resume();
      // Fallback in case stdin never closes (runner hangs before close):
      // still emit junk after 2 s so the case is deterministic. Keep a
      // ref'd handle so the event loop cannot drain before the write.
      delay(2000).then(() => {
        if (fired) return;
        fired = true;
        maybeWrite();
      });
      return;
    }
    case "silent": {
      record("silent-start");
      await delay(8000);
      record("silent-done");
      process.exit(0);
      return;
    }
    case "header-byte-hang": {
      // One header byte, then hang WITHOUT reading stdin: the runner's
      // stdin.end() write may EPIPE against a process that never reads, but
      // the exchange must still time out on the DEADLINE, not on the write.
      const h = Buffer.allocUnsafe(4);
      h.writeUInt32LE(10, 0);
      process.stdout.write(h.subarray(0, 1));
      record("one-header-byte");
      process.stdin.resume(); // keep the pipe open so no EPIPE ends us early
      await new Promise(() => {}); // hang; the runner must time out
      return;
    }
    case "body-stall-hang": {
      await readRequestFrame();
      const body = Buffer.from(JSON.stringify(statusReply()), "utf8");
      const h = Buffer.allocUnsafe(4);
      h.writeUInt32LE(body.length, 0);
      process.stdout.write(Buffer.concat([h, body.subarray(0, Math.floor(body.length / 2))]));
      record("body-half-sent");
      process.stdin.resume();
      await new Promise(() => {}); // hang; the runner must time out
      return;
    }
    case "frame-then-hang": {
      await readRequestFrame();
      writeReply(statusReply());
      record("reply-sent");
      process.stdin.resume();
      await new Promise(() => {}); // hang: complete frame but no EOF/exit
      return;
    }
    case "stdout-close-running": {
      await readRequestFrame();
      writeReply(statusReply());
      record("reply-sent");
      process.stdout.end(); // stdout EOF but process keeps running
      record("stdout-closed");
      process.stdin.resume();
      // Keep a ref'd handle so the loop stays alive the full 8 s (the
      // runner's deadline must fire while this process is still running —
      // that is the point of the case).
      await delay(8000);
      process.exit(0);
      return;
    }
    case "phase-spread": {
      // Every phase individually fits a 4 s budget; the TOTAL exceeds it.
      // Header phase ~1.6 s, body phase ~1.6 s, exit phase ~1.6 s. Keep
      // stdin open so the runner's stdin close does not end the fixture.
      // NOTE: the trailing exit phase must NOT be a bare delay — with no
      // other handle the event loop can drain and the process exits before
      // the deadline fires (observed). A ref'd keep-alive interval (armed
      // globally for hang modes below) covers this; phase-spread is added
      // to HANG_MODES so the interval is always present.
      await readRequestFrame();
      process.stdin.resume();
      await delay(1600);
      const body = Buffer.from(JSON.stringify(statusReply()), "utf8");
      const h = Buffer.allocUnsafe(4);
      h.writeUInt32LE(body.length, 0);
      process.stdout.write(h.subarray(0, 1));
      record("header-phase-done");
      await delay(1600);
      process.stdout.write(Buffer.concat([h.subarray(1), body]));
      record("body-phase-done");
      await delay(1600);
      record("exit-phase-done");
      process.exit(0);
      return;
    }
    case "fragmented-fast": {
      // Whole exchange finished comfortably inside 4 s: valid fragmented
      // reply with small chunks and short pauses (~0.5 s total).
      await readRequestFrame();
      process.stdin.resume();
      const full = frameOf(statusReply());
      for (let i = 0; i < full.length; i += 9) {
        process.stdout.write(full.subarray(i, Math.min(i + 9, full.length)));
        await delay(5);
      }
      record("reply-sent");
      setTimeout(() => process.exit(0), 0).unref?.();
      return;
    }
    case "exit-17": {
      await readRequestFrame();
      writeReply(statusReply());
      record("reply-sent");
      // Keep a ref'd handle so the event loop stays alive until the exit
      // (an unref'd timer alone lets the loop drain and the process exits
      // before the scheduled code 17 — observed). The runner must then see
      // the full frame, stdout EOF and a NONZERO exit.
      process.stdin.resume();
      await delay(300);
      record("exit-17-now");
      process.exit(17);
      return;
    }
    case "self-terminate": {
      await readRequestFrame();
      writeReply(statusReply());
      record("reply-sent");
      // Keep a ref'd handle so the event loop stays alive until the signal
      // (an unref'd timer alone lets the loop drain and the process exits
      // 0 before SIGTERM lands — observed). Terminate self by signal after
      // the frame lands. On Windows, process.kill(pid, 'SIGTERM') on self
      // does NOT deliver a signal: it surfaces as an exit (observed exit
      // code 1), so record that as the platform outcome and let the driver
      // treat it as "signal unsupported on this platform".
      process.stdin.resume();
      await delay(300);
      try {
        process.kill(process.pid, "SIGTERM");
        // If we are still alive 500 ms later, the signal was not delivered.
        await delay(500);
        record("signal-unsupported");
        process.exit(0);
      } catch {
        record("signal-unsupported");
        process.exit(0);
      }
      return;
    }
    case "stdin-fail": {
      // Never read stdin AND exit immediately. The runner's stdin.end()
      // write then fails with EPIPE — the harness must report the
      // input-pipe cause, nonzero, with no watchdog noise. The reply bytes
      // are NOT written: a complete frame plus a clean exit would (and did)
      // pass, which is exactly the false positive this case must prevent.
      // The write failure is the deterministic outcome the case proves.
      record("exiting-without-reading-stdin");
      process.exit(0);
      return;
    }
    default:
      process.stderr.write(`fixture: unknown mode '${mode}'\n`);
      process.exit(2);
  }
}

// Safety: if anything throws before a verdict, fail loudly.
process.on("uncaughtException", (e) => {
  record(`uncaught: ${e.message}`);
  process.stderr.write(`fixture: uncaught: ${e.message}\n`);
  process.exit(4);
});

// Hang modes end in an INFINITE await, which Node would otherwise report as
// an "unsettled top-level await" and exit 13 once the event loop drains
// (observed: the hang modes died in ~160 ms instead of hanging). Keep the
// loop alive explicitly for every mode that is meant to hang or run long.
const HANG_MODES = new Set([
  "truncated-header",
  "truncated-body",
  "oversize",
  "header-byte-hang",
  "body-stall-hang",
  "frame-then-hang",
  "stdout-close-running",
  "phase-spread",
  "silent",
  "junk-900ms",
  "junk-after-eof",
  "exit-17",
  "self-terminate",
]);
if (HANG_MODES.has(mode)) {
  // A ref'd interval keeps the event loop alive indefinitely; the runner's
  // deadline (or the driver's guard) ends the exchange, never this.
  setInterval(() => {}, 60000);
}

await main();

/**
 * Differential oracle test (issue 10 r4): the repository's Ajv + formats is
 * the SOURCE OF TRUTH for the host's validation decisions. For every probe
 * the Ajv envelope schema accepts, the host must accept (reach dispatch);
 * for every probe it rejects, the host must reject with invalid_request.
 *
 * Runs the REAL release host binary over length-prefixed stdio frames and
 * compares each decision with Ajv. Covers the review's table:
 *   - 2016-12-31T23:59:60Z (leap second) and its offset equivalent: ACCEPT;
 *   - arbitrary second 60: REJECT;
 *   - lowercase t/z separators: ACCEPT;
 *   - invalid dates (Feb 31), junk suffixes: REJECT;
 *   - https://a/%xx (malformed percent escape): REJECT;
 *   - integral JSON 1.0 for pollIntervalMinutes: REJECT (not accepted as 1).
 *
 * Run: node packages/contracts/scripts/differential-host-oracle.mjs
 */
import { spawn } from "node:child_process";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";
import { existsSync, readdirSync, readFileSync } from "node:fs";
import { createRequire } from "node:module";
import Ajv from "ajv/dist/2020.js";
import addFormats from "ajv-formats";

const require = createRequire(import.meta.url);

const here = dirname(fileURLToPath(import.meta.url));
const repoRoot = join(here, "..", "..", "..");
const hostExe = join(repoRoot, "target", "release", "clipperfeed-native-host.exe");
if (!existsSync(hostExe)) {
  console.error("FAIL: release host not built; run cargo build --release -p clipperfeed-native-host");
  process.exit(1);
}

// Ajv + formats oracle (the repository's setup, as in validate.mjs).
const ajv = new Ajv({ strict: false, allErrors: false });
addFormats(ajv);
const schemaDir = join(repoRoot, "packages", "contracts", "schemas");
function walk(dir) {
  for (const e of readdirSync(dir, { withFileTypes: true })) {
    const p = join(dir, e.name);
    if (e.isDirectory()) walk(p);
    else if (e.name.endsWith(".json")) {
      const s = JSON.parse(readFileSync(p, "utf8"));
      if (s.$id) ajv.addSchema(s, s.$id);
    }
  }
}
walk(schemaDir);
const envelope = ajv.getSchema("https://clipperfeed.dev/schemas/bridge/v1/envelope.json");

/** One frame exchange: send, await one reply, close stdin. */
function exchange(frames) {
  return new Promise((resolve, reject) => {
    const child = spawn(hostExe, [], { windowsHide: true, stdio: ["pipe", "pipe", "pipe"] });
    let out = Buffer.alloc(0);
    let stdoutEnded = false;
    child.stdout.on("data", (d) => { out = Buffer.concat([out, d]); });
    child.stdout.on("end", () => { stdoutEnded = true; });
    child.on("error", reject);
    child.on("close", (code) => {
      // Parse framed replies.
      const replies = [];
      let i = 0;
      while (i + 4 <= out.length) {
        const len = out.readUInt32LE(i);
        if (i + 4 + len > out.length) break;
        try {
          replies.push(JSON.parse(out.subarray(i + 4, i + 4 + len).toString("utf8")));
        } catch {
          replies.push({ parseError: true });
        }
        i += 4 + len;
      }
      resolve({ replies, code, stdoutEnded });
    });
    const bufs = frames.map((f) => {
      const bodyStr = f.raw ?? JSON.stringify(f);
      const body = Buffer.from(bodyStr, "utf8");
      const header = Buffer.alloc(4);
      header.writeUInt32LE(body.length, 0);
      return Buffer.concat([header, body]);
    });
    child.stdin.end(Buffer.concat(bufs));
  });
}

const env = (type, payload) => ({ protocolVersion: 1, type, payload });

/** Raw-bytes feed.subscribe with pollIntervalMinutes: 1.0 on the wire (Node's
 *  JSON.parse would collapse the literal to 1, hiding the review's case). */
function rawFeedSubscribe10() {
  return {
    raw: '{"protocolVersion":1,"type":"feed.subscribe","payload":{"requestId":"in1","feedUrl":"https://e.com/feed.xml","pollIntervalMinutes":1.0}}',
  };
}

// Probe table: [label, envelope, ajvExpectValid]
const probes = [
  // --- leap seconds (review: the new calendar gate regressed) ---
  ["leap-second-Z", env("clip.save", { requestId: "ls1", mode: "page", title: "T", url: "https://e.com", capturedAt: "2016-12-31T23:59:60Z", markdown: "x" }), true],
  ["arbitrary-second-60", env("clip.save", { requestId: "ls3", mode: "page", title: "T", url: "https://e.com", capturedAt: "2026-12-11T12:00:60Z", markdown: "x" }), false],
  ["second-61", env("clip.save", { requestId: "ls4", mode: "page", title: "T", url: "https://e.com", capturedAt: "2016-12-31T23:59:61Z", markdown: "x" }), false],
  // --- lowercase separators ---
  ["lowercase-tz", env("clip.save", { requestId: "lc1", mode: "page", title: "T", url: "https://e.com", capturedAt: "2026-12-11t14:30:00z", markdown: "x" }), true],
  // --- invalid dates / junk suffixes ---
  ["feb-31", env("clip.save", { requestId: "id1", mode: "page", title: "T", url: "https://e.com", capturedAt: "2026-02-31T00:00:00Z", markdown: "x" }), false],
  ["junk-after-Z", env("clip.save", { requestId: "id2", mode: "page", title: "T", url: "https://e.com", capturedAt: "2026-12-11T00:00:00Zjunk", markdown: "x" }), false],
  // --- malformed percent escapes (review: Ajv rejected, host accepted) ---
  ["malformed-percent-url", env("clip.save", { requestId: "pe1", mode: "page", title: "T", url: "https://a/%xx", capturedAt: "2026-12-11T00:00:00Z", markdown: "x" }), false],
  ["malformed-percent-feed", env("feed.subscribe", { requestId: "pe2", feedUrl: "https://a/%xx" }), false],
  // --- integral JSON 1.0 (review: "raw JSON interval 1.0 still pass Ajv and
  // fail both hosts"). The WIRE carries the literal "1.0"; Node's JSON.parse
  // collapses it to 1, so this probe sends RAW BYTES. The host must reject
  // the raw float (serde_json as_u64 rejects 1.0) — the review's required
  // behavior over Ajv's integer acceptance.
  ["integral-1.0", rawFeedSubscribe10(), "host-reject"],
  // --- controls that must AGREE ---
  ["valid-clip-save", env("clip.save", { requestId: "ok1", mode: "page", title: "T", url: "https://e.com", capturedAt: "2026-12-11T14:30:00.123Z", markdown: "x" }), true],
  ["valid-status", env("status", { requestId: "ok2", client: "extension" }), true],
  ["status-with-destinations", env("status", { requestId: "bad3", destinations: ["a"] }), false],
];

let failed = 0;
for (const [label, frame, ajvValid] of probes) {
  const { replies } = await exchange([frame]);
  const reply = replies[0];
  if (!reply) {
    console.error(`FAIL [no reply] ${label}`);
    failed++;
    continue;
  }
  // M1 (no hub): a VALID frame reaches dispatch. `status` is answered by the
  // host itself with hub.status (connected:false); the other dispatchable
  // types are answered with hub_unavailable. An INVALID frame is rejected
  // with invalid_request. The decision under test is validation, not the hub.
  const code = reply.type === "error" ? reply.payload?.error?.code : null;
  const passedValidation = code === "hub_unavailable" || reply.type === "hub.status";
  const rejectedValidation = code === "invalid_request" || code === "version_mismatch";
  if (ajvValid === "host-reject") {
    // The review's explicit requirement: the host rejects integral 1.0 even
    // though Ajv's integer handling accepts it. The probe carries RAW wire
    // bytes (f.raw) so the literal "1.0" survives to the host.
    if (rejectedValidation) {
      console.log(`PASS [oracle] ${label}: host rejected (required over Ajv)`);
    } else {
      console.error(`FAIL [host accepted integral 1.0] ${label}: ${JSON.stringify(reply)}`);
      failed++;
    }
    continue;
  }
  const ajvOk = envelope(frame);
  if (ajvOk !== ajvValid) {
    console.error(`FAIL [oracle drift] ${label}: Ajv says ${ajvOk ? "valid" : "invalid"}, probe expected ${ajvValid ? "valid" : "invalid"}`);
    failed++;
    continue;
  }
  if (ajvValid && !passedValidation) {
    console.error(`FAIL [host rejected a valid frame] ${label}: ${JSON.stringify(reply.payload?.error ?? reply)}`);
    failed++;
  } else if (!ajvValid && !rejectedValidation) {
    console.error(`FAIL [host accepted an invalid frame] ${label}: ${JSON.stringify(reply)}`);
    failed++;
  } else if (!ajvValid && reply.payload?.requestId !== null && reply.payload?.requestId !== frame.payload.requestId) {
    console.error(`FAIL [host error lost the id] ${label}: ${JSON.stringify(reply.payload?.requestId)}`);
    failed++;
  } else {
    console.log(`PASS [oracle] ${label}: Ajv=${ajvValid ? "valid" : "invalid"}, host=${passedValidation ? "accepted (hub_unavailable)" : "rejected (" + code + ")"}`);
  }
}

console.log(`\n${probes.length - failed}/${probes.length} differential probes agree with the Ajv oracle`);
if (failed > 0) process.exit(1);

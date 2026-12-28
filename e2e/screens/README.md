# Screen scenarios of the real app

After `npm ci` on Windows run `npm run e2e:screens` at the repository root. This builds the debug desktop
and native host, then runs at most four isolated scenarios at once. For a subset use
`npm run e2e:screens -- feeds editing`. With the same binaries already built, `node e2e/screens/run.mjs feeds editing` skips the build.

Inspect `test_evidence/screens` for the named steps and failure screenshots. Open
`test_evidence/quality/index.html` for the three originals beside their light and dark clips.
The associated checks are in `findings.json`. Any missed check, browser error or failed cleanup fails the run.

These drive the real debug app through its window (WebView2 over remote debugging, playwright-core), on the
probe's driver (`e2e/probe/driver.mjs`). Each scenario gets its own profile folder and made-up vaults in the
system temp folder and removes them at the end. The installed ClipCatcher is never started or read.

- `kit.mjs`: `world(a)` starts the app with the made-up site beside it (`site.mjs`: two feeds, article pages
  with pictures, a failing feed, the clip-quality pages under `/q/`). `seed(a)` makes a filled vault through the
  hub and reloads the window. `bridge(a, clip)` saves a clip the way the browser extension does (native host and
  pipe). `pick(a, path)` is what the next native folder or file chooser answers; `opened(a)` lists what would
  have opened another program (Explorer, a browser, the PDF viewer); the debug hub does both only under `--probe`.
  `shot(a, name)` writes `test_evidence/screens/<name>.png`. `unlock(a)` types the passphrase on the lock screen.
- `vaults.mjs` (`migration`, `sharedVault`, `restartForReal`) is the encryption of a plain vault, begun at Settings >
  Encryption and lock > Encrypt this vault. `sharedVault` does it on a made-up Obsidian vault with hundreds of notes of
  its own and clips of version 0.1.0, through a kill, both ways of unlocking and back to plain files, while other programs keep files shut: the plan that names what is in the way, the job that waits for a clip, and a decryption that does not need the file of another program. `restartForReal`
  runs a copy of the app without `--probe`, because only then the app starts its own successor after "Encrypt now".
- `polish.mjs` (`firstDay`) is what a new user sees first: the five starter views, the first clip at the top of the vault,
  the card foot, and tabs that come back after a restart with nothing of the vault left in the web view.
- A scenario is `export async function name(a) { const { page, base } = await world(a); ... }` and uses
  `a.page` (playwright), `a.call(command, request)` to look at what the hub says, `a.restart()`, `a.kill()`,
  `a.migration(command, request)` from the driver. After a restart call `arm(a)` again (or `restart(a)` of the kit).
- By hand: `node e2e/screens/try.mjs e2e/screens/<file>.mjs <export>`.
- To look around: `CF_HOLD=me CF_SEED=1 node e2e/screens/hold.mjs &` keeps one app open (seeding takes about a
  minute; `test_evidence/me.json` appears when it is ready), `CF_HOLD=me node e2e/screens/poke.mjs file.mjs` runs
  `export default async (page, held) => {}` against it (`held.shot`, `held.call`, `held.pick`, `held.host`,
  `held.feedPort`, `held.root`), and creating `test_evidence/me.stop` ends it.
- `CF_APP_DIR` points all of this at a copy of the two programs instead of `target/debug`.
- `store.mjs` makes the store picture of the app (a clip saved through the native host, open with its pictures). It also works
  with release programs, which have no `--probe`: `CF_APP_DIR=<folder> CF_SHOTS=<folder> node e2e/screens/store.mjs`.

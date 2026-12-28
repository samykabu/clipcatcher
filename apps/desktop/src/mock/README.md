# Mock backend

A fake Tauri that answers every command of the Cutting mat contract
(`src/api/contract/`) from memory, so the window runs in a plain browser
without the hub. It is for development and tests only and is never part of a
production build (`test/mock-not-in-production.test.mjs` proves it).

## Start

```
cd apps/desktop
npm run dev:mock
```

Open http://localhost:1420. The dev server adds `src/mock/install.ts` before
the app's own script, in this mode only. It does nothing when a real Tauri is
there.

## Sample data

Three vaults: **Personal** (open, encrypted, 465 clips, feeds, an Arabic
folder), **Company** (plain, small) and **Archive** (encrypted, locked, 412
clips). Six installed plugins and a catalog of thirteen. Personal has two
protected folders, **Private** (locked) and **Family** (unlocked), and four AI
keys: two from before folders could be chosen, "Claude Code" (Tech and the
locked Private) and "Reading assistant" (one folder that was protected after it
was chosen, one that is gone, and two folders of Company). A test changes a
protection with `__CF_MOCK__.world.vaults[i].data.protectedFolders`. The mock's "today" is
24 December 2026.

Secrets:

| Vault | Passphrase | Recovery key |
| --- | --- | --- |
| Personal | `correct horse battery staple notes` | `K7QF-2MXD-9TRA-HV4C-PL8N-W3YE` |
| Archive | `old shelves keep quiet secrets` | `R2DM-8KXA-4TQZ-JN6B-Y9PL-C5WH` |

Windows Hello works for Personal. Anything else answers `wrong_secret`.

## Protected folders

Personal has one protected folder, **Private**, which starts **locked**: it holds a folder
(`Private/Taxes`), seven clips and one clip that was saved while it was locked. None of that shows until
it is unlocked: the tree lists `Private` once with `protection: "locked"` and zero counts, the vault's
totals leave it out, and no list, search, tag, link, switcher answer or `clip_get` finds its clips.
Every other folder is a normal one (`Engineering` with `Engineering/Rust`, and so on) and can be protected.

| Folder | Password | Recovery key | Windows Hello |
| --- | --- | --- | --- |
| Private | `seven quiet lamps guard this drawer` | `P4TX-9LQA-6MRD-HK2V-W8NC-Y3EJ` | off |

- **Hello** opens a folder only after it was turned on for that folder (`folder_hello_set` with the password
  or the recovery key, or `hello: true` in `folder_protect_setup`). Before that it answers `unsupported`, as
  for a vault. The mock's computer can always do Hello (`HELLO_AVAILABLE` in `engine/session.ts`).
- **The password rule** is in one place: `strongEnough` in `engine/session.ts` (five different words,
  20 characters, at most 1024 bytes, as the hub's `strong`). `passphrase_check` answers `ok` from it, and
  `folder_protect_setup`, `folder_password_change` and `rekey_start` refuse with `weak_passphrase` by it.
- **Protecting** a folder: `folder_protect_check`, `folder_protect_setup` (answers a new recovery key; nothing
  shows yet), `folder_protect_start` with that key typed back. The job (`folder_protect`) takes about four
  seconds of the mock's clock, can pause, go on and stop through `job_pause`, `job_resume` and `job_cancel`,
  and ends with one file skipped and one failed when the folder holds three or more. A stopped job leaves
  the folder protected with `notProtected` above zero. `folder_unprotect_start` runs the other way and
  leaves a normal folder.
- **Lock and unlock**: `folder_lock` answers the session with a higher generation and sends
  `session-changed`; `folder_unlock` sends `vault-data-changed`. A lock pauses the folder's job and the
  unlock lets it go on. Locking the vault locks its protected folders, and they stay locked afterwards.
- **Damaged**: the `damaged` switch (below) makes every locked protected folder answer as damaged.
- Where it lives: `engine/protect.ts` takes the clips and folders of a locked folder out of the vault's
  lists (the one place that hides them), `handlers/protected.ts` has the commands.

## Switches

Put them in the address, `http://localhost:1420/?mock=locked,slow`, or change
them while the page runs: `__CF_MOCK__.set({ offline: true })`.

| Switch | What it does |
| --- | --- |
| `locked` | Personal starts locked; three clips wait behind the lock, one of unknown origin |
| `offline` | Commands that need the network answer `offline`; the catalog shows its last copy |
| `slow` | Every answer waits 1200 ms (`slow:300` for another time) |
| `errors` | Every command that changes something fails with `storage_failure` (`errors:3`: every third) |
| `partial` | Personal is 62 % encrypted, with a paused encrypt job |
| `firstRun` | No vaults, setup not done |
| `readOnly` | The open vault can only be read |
| `noCatalog` | This build has no plugin catalog |
| `damaged` | Every locked protected folder is damaged: `protection: "damaged"` in the tree, and `folder_unlock` answers `folder_damaged`. Read the tree again after changing it |
| `update` | A newer version of the app (9.9.9) is on offer; without it "Check now" answers that the app is up to date |
| `whatsNew` | This is the first start after an update: "What's new" shows once the vault is open. Only read when the page loads |

`locked`, `partial` and `firstRun` rebuild the sample data when they change.

In the console, `__CF_MOCK__` also has `reset()` (sample data again),
`switches()`, `emit(event, payload)` (send an event as the hub would) and
`pick({ folder, file })` (what the folder and file choosers answer; `null`
means cancelled).

## In tests

```js
import { call } from "../src/api/client.ts";
import { installMock, manualClock } from "../src/mock/index.ts";

const clock = manualClock();
globalThis.window = {};
const mock = installMock(globalThis.window, { clock, switches: { locked: true }, switchMs: 0 });
const vaults = await call("vaults_list", {});
await clock.advance(1000); // jobs, the slow switch and plugin runs move only with the clock
```

Run one file: `node --experimental-strip-types --test test/mock-basics.test.mjs`.

## Layout

- `index.ts`: `installMock`, the handler table (one entry per command, checked by the compiler)
- `engine/`: dispatch and scope rules, events, clock, jobs, paging, queries
- `handlers/`: the commands, by area
- `data/`: the sample vaults, plugins and catalog

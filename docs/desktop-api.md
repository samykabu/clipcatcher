# Desktop API
The exact wording is code, and this document is checked against it:

| What | Where |
|---|---|
| Types of every input and output | `apps/desktop/src/api/contract/*.ts` |
| Command names, scope, owner | `COMMANDS` in `apps/desktop/src/api/contract/commands.ts` |
| Events | `EVENTS` in `apps/desktop/src/api/contract/events.ts` |
| Typed client for the views | `apps/desktop/src/api/` (one module per area) |
| In-browser backend for development and tests | `apps/desktop/src/mock/`, started with `npm run dev:mock` |
| Extension messages | `packages/contracts/schemas/bridge/v1/`, described in `packages/contracts/BRIDGE-VAULTS.md` |

The tables in sections 4, 5 and 9 are made from those files by `apps/desktop/test/contract-doc.test.mjs`. That test fails when this document is behind; run it with `CF_WRITE_DOC=1` to rewrite the tables. Change the contract files, never the tables.

## 1. Rules for every command

1. **Call:** `invoke(name, { request: <input> })`. The hub answers with `<output>`, or the command fails with one `CommandError`:
   `{ code, message, detail? }`. `message` is short plain English that a screen may show as it is. It never contains clip text, a title or a full address.
2. **Names** are the keys in the command table. The earlier window has been retired.
3. **Fields** are camelCase. Times are whole seconds since 1970 (`...At`). Ids are opaque text; a clip is never identified by its path.
4. **Every vault request carries `vaultId`** as the first field. Scope decides what the hub does with it:

   | Scope | Meaning | The hub answers |
   |---|---|---|
   | open vault | Works inside the vault the window shows, unlocked | `vault_changed` when `vaultId` is not the open vault, with `detail.openVaultId`. `vault_locked` when it is locked. `vault_unavailable` when its folder is gone. It never answers from another vault. |
   | any listed vault | Names a vault but does not need it open or unlocked (rename, unlock, open) | `not_found` for an id that is not listed |
   | vault optional | Works without a vault; vault-bound parts of the answer are then empty | as "open vault" when an id is given |
   | app | No vault | - |

5. **Errors.** Any command may give `invalid_input`, `storage_failure`, `internal` or `timeout`. The tables list the others. The full list with meanings is `ErrorCode` in `contract/common.ts`. The window treats a code it does not know as `internal`.
6. **Paging.** Lists that can be long take `{ cursor?, limit? }` (limit 1 to 200, default 30) and answer `{ items, nextCursor, total }`. `nextCursor` is null at the end. `total` is the size of the whole list, for "60 of 412". A cursor is opaque and belongs to one query; when the list changed too much the hub answers `stale_cursor` and the window starts again from the first page (the client's `pages()` helper does this). Search inside a folder is the same command with `query.search`.
7. **Change detection.** A clip is saved with the `revision` it was read with. If the file changed, the hub answers `conflict` and changes nothing. A canvas uses a rising `revision` number the same way.
8. **Undo.** A command that can be undone answers `undo: { token, expiresAt }`; the matching `..._undo` command takes the token once.
9. **Long work** (PDF, encrypting, export, feed check, catalog install) is a `Job`. The start command answers the job; progress comes with the `job-changed` event; `jobs_list` gives the state after a reload.
10. **Generation.** The session has a number that rises with every open, lock, unlock and switch. The window adds the current generation to open-vault requests. The hub checks it, and the window drops anything older, so a late answer for the vault it left is never shown.
11. **Locked.** While the open vault is locked, every "open vault" command answers `vault_locked` and nothing else. No title, count or feed name crosses the boundary. Only the session, the vault list, unlock, and the number of waiting clips are available. On `session-changed` with state `locked` the window drops all vault data it holds and shows the lock screen only.
12. **Secrets.** Passphrases and recovery keys pass through the window only in `vault_create`, `vault_unlock`, `passphrase_*`, `recovery_key_*`, `encryption_setup`, `hello_set`, `device_unlock_set`, `decrypt_start` and `rekey_start`. The window keeps them in memory only as long as the field is on screen, never in `localStorage`, and inputs carry `autocomplete="off"`. A wrong one gives `wrong_secret` without detail. The vault secret itself never leaves Rust.
13. **Logs** on both sides hold codes and ids only.

## 2. Where things are stored

| Thing | Where | Why |
|---|---|---|
| Clips, own notes, pictures | Files in the vault folder (`.md` or `.md.age`) | The owner's files |
| **Saved views** | Table `saved_views` in the vault's database `<app data>/vaults/<vault id>/vault.db` | They name categories and tags, which are clip content. Encrypted with the vault. |
| **Window layout** (open tabs with their captions, splits, sizes) | Record `layout/window` in the vault's database (table `library_documents`) | Captions name clips, feeds, tags and search words. Encrypted with the vault; never in the web view's storage. |
| **Saved searches** | Records of kind `search` in the vault's database (table `library_documents`, beside the saved views) | What is typed into a search can be private. Encrypted with the vault; never in the window's plain layout store. |
| **Canvases** | Table `canvases` in the vault's database, one JSON document per canvas | They hold note text and point at clips. Encrypted with the vault. The "Whole library" canvas is made on request and stored nowhere. |
| **Per-vault settings** (`VaultSettings`, lock timers, Windows Hello choice) | Table `settings` in the vault's database | They travel with the session and are read only after unlock. One exception below. |
| Lock timers while locked | A copy of `lockAfterMinutes` and `lockWithWindows` is not needed while locked (a locked vault has nothing to lock). No copy is kept in `app.db`. | - |
| Whether Hello is set up for a vault | `app.db`, beside the Hello blob in local app data | The lock screen must offer "Use Windows Hello" before unlock. It says nothing about content. |
| Feeds, articles, read state, read later, starred, categories, training, Home interests, clip index, reading progress, deleted clips, plugin state and plugin permission for this vault, remembered plugin options, vault-scope plugin settings | The vault's database | Local app data |
| App settings (`AppSettings`), list of vaults, last open vault, installed plugins, app-scope plugin settings (toggle, choice, number, colour only), plugin pins, agent server port and key hashes, which vaults each agent key may use, browser connection, catalog cache | Plain `app.db` | Needed before any vault is open. No clip or feed data. |
| PDF and export folder of a vault | `VaultSettings.exportFolder` in the vault's database. For an encrypted vault the hub refuses a folder inside the vault. | Decision 3 of the encryption plan |

Feeds do not travel with the folder: copying a vault folder to another PC brings clips, not feeds, views, canvases or settings. `vault_remove` leaves the database unless `deleteAppData` is true.

## 3. Notes by area

**Vaults and session.** `session_get` and the `session-changed` event are the window's source of truth. `vault_open` is the switch: with `whenBusy: "ask"` (the default) it fails with `vault_busy` and `detail.blockers` (`saving`, `pdf`, `migration`, `feeds`), so the window can ask "Stop the PDF and switch" or "Wait, then switch" and call again with `stop` or `wait`. Unsaved edits are the window's own business: it asks before calling. A locked target opens as state `locked`. If the target cannot open, the old vault stays closed and the session is `unavailable` with a `problem`. `vault_add` never converts or encrypts a folder; `vault_scan` tells the window what it found first, including a folder that is already listed under another path (`knownAs`), where the owner must say moved or copied.

**Lock.** `vault_lock` with a PDF running: `ask` fails with `vault_busy`, `wait` locks when it is done, `stop` cancels it. **Unsaved edits** are kept in the vault's database, encrypted with it: while an edit is unsaved the window writes the whole text (properties and body), the body and the revision it started from with `draft_keep`, shortly after typing stops and at the latest every few seconds. A draft has a name the window makes once per edit. `clip_get` gives the draft every time, until `clip_save` (with `draft`) or `draft_drop` (with `draft`) names it; a newer draft of the same clip is not touched by an older name. Before the vault closes in an orderly way the app sends `flush-now` with a token and a reason (`lock`, `auto`, `switch`, `quit`, `close`, `restart`; `hide` and `shutdown` close nothing for certain) and waits for two answers of `flush_done` with the same token. The window sends the first at once (`writing: true`): it heard and writes. The app waits at most 1.5 seconds for it, and a window that does not send it is taken for gone and holds nothing back. The second answer comes when the writing is over and says whether anything is still unwritten (`unsaved: true`). For a closing the person asked for the app waits up to 30 seconds for it; a result that does not come by then counts as unwritten. A closing that happens whatever the answer (`auto`, and "Close anyway") waits 5 seconds at most. For a lock, switch or Quit the person asked for, the vault then stays open: `vault_lock` and `vault_open` fail with `vault_busy` and the blocker `unsaved`, a Quit from the tray or `app_quit` leaves the app running, and the window offers "Stay", "Try again" and "Close anyway" (`unsaved: "close"`, which always closes). A lock that comes by itself (`auto`: idle, Windows lock, sleep) and a window that does not say it heard hold nothing back; a lock that comes by itself also ends the wait of a closing that has the turn, which then does not happen. **A vault that is still in use.** After the window's answer the app waits a few seconds for work that still holds the vault (a file being written, a job at its current file), and no longer. A lock or switch the person asked for is then refused with `vault_busy` and the blocker `saving`, and the vault stays open as it was. A lock that comes by itself is not dropped: it stays owed and is tried again every second, with nothing held between the tries. Meanwhile every "open vault" command answers `vault_busy` ("This vault is locking…"), agents are told the vault is locked, and the session is `unavailable` with that `problem`, so the window takes the vault off the screen. The session becomes `locked` only when the keys have left memory, by itself, as soon as the vault is free. While a closing runs, `session_get` answers `switching`, also for a lock. A job that is started or resumed while other work holds the vault waits up to a minute, then pauses with `vault_busy` ("The vault is in use by other work…") and can be resumed. The steps of a migration that restart the app (`encrypt_start`, `recovery_key_confirm` of a new key, the end of a decryption) ask the same way with the reason `restart` and do not go on over unwritten work: the two commands fail with `vault_busy` and the blocker `unsaved` before anything is recorded, and the decryption job pauses with that error and can be resumed. The window takes no input from `flush-now` until the session changes or the app sends `flush-end` with that token, which it does whenever a closing ends, also one that did not happen. A window that hears neither for 30 seconds asks `flush_state` with the token and stays as it is while the app answers `closing: true` (the closing still runs, or the app is switching). The window says it listens with one `flush_done` without a token at its start. An automatic lock by idle time is also announced by `lock-soon`. New recovery keys are shown once and take effect at `recovery_key_confirm`, where the owner types the key back; until then the old key counts. `waiting_clips` lists what was clipped while locked; an item of `unknown_origin` must be looked at, accepted or thrown away.

**Encryption and migration.** A plain vault gets its keys with `encryption_setup` (this encrypts nothing), then `encrypt_check`, `encrypt_plan` (paged: will change, uncertain, untouched) and `encrypt_start`. The job can pause and continues after a crash; meanwhile `encryption` is `partial`. The result lists converted, skipped and failed files with a reason code each, and where plain copies may remain. `decrypt_start` is "Stop encrypting this vault", `rekey_start` is "Re-encrypt everything with a new key" (authorize with `current` via passphrase, recovery key or Hello and supply a distinct new passphrase in `next`. Its result carries the new recovery key once), `export_plain_start` writes a plain copy elsewhere. The design draws no screens for decrypt and rekey progress; they are the same job screens.

**Clips and folders.** `folders_tree` is small and whole. The tree's "first files and Show all 412" is `clips_page` with `folder`, `subfolders: false` and `limit: 6`; `Folder.direct` is the number on the row. `clips_page` serves cards, table and timeline; the board asks `clips_groups` for its columns and `clips_page` with `query.group` for each column's cards, and the timeline uses the same pair with `by: "date"`. Counts for Unread / Read / All come with every page. On a layout change, `anchorId` starts the first page at a visible clip, falling back to the top when absent. A cursor takes priority. A folder’s `categoryId` comes from its newest directly filed clip with a known category. Clearing an accepted category recalculates the suggestion against current evidence. Removing a folder moves its clips to Inbox. Deleting clips keeps them 30 days.

**Reading and editing a clip.** `clip_get` gives the body without front matter, the fixed properties, the revision, links and pictures. `clip_save` sends the whole body (the editor keeps untouched text byte for byte) and any changed properties. A changed title renames the file and rewrites `[[links]]` in other clips (`relinked`). On `conflict` the window reads the file's version with `clip_get` and offers Keep mine (save again with the new revision), Use the file's version, or Keep both (`clip_create` with "(my edit)" in the title). Pictures reach the window only as app addresses (`picture`, `Attachment.url`), served with `no-store`; `clip_picture_save_copy` is the explicit plain copy.

**Properties** are a fixed set: title, source, author, published, saved, category, tags. There are no custom properties. `PropertyChange` leaves out what stays and uses null to clear.

**Links between clips** are written `[[Exact clip title]]`. `clip_titles` feeds the link dialog with the vault-relative file path in `relativePath`, `clip_by_title` resolves an optional logical `relativePath` (relative to the vault, without the encryption suffix) when supplied and otherwise matches the title, `clip_links` lists both directions and the unresolved ones.

**Saved views** keep layout, status, sort, grouping, flag, category, tag, hidden table columns and pictures. A clip view with `status: "all"` and `explicitAll: true` keeps showing all clips even with the unread default enabled. Older All views without the marker inherit the default. They do not keep the folder, the search text or the place. The hub makes five views of clips once for every vault, the first time its views are read (a new vault, an opened folder, a migrated one, one from before they existed): All clips (`all-clips`), By folder (`by-folder`), Table (`table`), Saved by day (`saved-by-day`) and To file (`to-file`). A view the owner deletes later stays deleted. "All clips" cannot be deleted and is put back if it is missing; the last view of a kind cannot be deleted either (`conflict`). A name is used once per kind (`already_exists`). There is no starter view of articles: the reader saves one when its layout is first changed.

**Order of clips.** Newest first. Clips saved in the same second follow their titles without case, a run of digits by its number ("Notebook 9" before "Notebook 10"); the id settles what is left, so pages never shift. Sorting by title uses the same order, and every other sort keeps it among equals.

**Window layout.** `layout_get` and `layout_set` keep the window's tabs, splits, sizes and tab captions for a vault as one JSON object (at most 512 kB) in the vault's database, record `layout/window` of `library_documents`, so they are encrypted with the vault and come back after a restart. The hub does not read it. The window writes it before it locks or leaves a vault, and keeps nothing of a vault in the web view's storage; what an older build left there is carried into the vault that opens and removed for all others.

**Canvas.** The window sends the whole canvas on save. Membership in a group is geometric. A group tied to a folder moves the file when a card is dropped in: the window calls `clips_move_to`, then saves the canvas. The generated whole-library canvas cannot be saved (`unsupported`).

**Feeds and articles.** The five layouts and the grouping are view state, kept in a saved view of kind `articles`; the data is the same `articles_page`. `feed_follow` checks the exact address before it adds it. `feed_change` with a new `url` is "Use the new address". Feeds pause while the vault is locked and catch up after unlock; `feeds_counts.paused` says why nothing moves.

**Home** uses `home_overview` for the page, `home_plan` for a reading budget and `home_skip` for a dismissed article.

**Search.** `search_page` understands `tag:`, `folder:`, `feed:`, `is:unread|read|starred`, `in:clips|articles` and `"quoted phrases"`; all other words must all match. The answer says how the hub read the words, so the window can show chips and mark a word it ignored. `search_words` gives examples and values from the open vault. Twenty results at a time, clips first. `searches_list`, `search_save` and `search_delete` keep searches in the vault: each answers the whole list, newest first; the same text for the same place is kept once; a vault keeps at most 50 (`conflict` beyond that). The window moves searches that an earlier version kept in its layout store into the vault once.

**Capture.** The extension chooses its own content. For an address or a Reader clip, Article extracts the main text and Page keeps the full converted page or cached feed entry. Selection falls back to Article when no selection is available. With both pictures and keepPictures enabled, new clips can download up to 40 distinct web pictures in the background. A failed download leaves its link in place. A concurrent edit or lock prevents the rewrite.

**Settings.** `AppSettings` belong to the app, `VaultSettings` to the vault; the Settings window marks each group. `app_info.features` says what this build can do: a screen hides what is false instead of showing a button that does nothing.

**Plugins** are installed for the app and allowed per vault. `plugins_list` and `plugin_get` take the vault to report `allowedHere`. `contributions` answers "what is offered in each place, here and now"; bars and menus read only that. `plugin_run` returns exactly one result; an `edit` goes into the draft, a `file` waits in the hub until `plugin_file_save`. `plugin_preview` returns cleaned HTML or SVG for an `<iframe sandbox="" srcdoc>`, never anything else. An update that wants more keeps the old version running until `plugin_update` is called with `allowMore`. While the vault is locked plugins get nothing and these commands answer `vault_locked`.

**Catalog.** With no address in the build, `catalog_status.state` is `not_configured` and the other catalog commands answer `catalog_unavailable`: the page says the catalog is not available yet. Search runs on this computer over the last good index.

**PDF.** For an encrypted vault `PdfPlan.saveFolder` is outside the vault and `plainWarning` is true. One PDF job per vault. When a file with the name exists, `pdf_make` with `existing: "ask"` starts nothing and answers `fileExists` with a `replaceToken` that names the file it found. Replace sends that token back as `PdfOrder.replaceToken`; only that very file is replaced. If the file was exchanged or edited since the question, or the token is missing, both files are kept and the job's `fileName` is the free name.

**AI agents.** Keys have acts (`read_clips`, `search`, `save_clips`, `manage_feeds`) and a list of vaults. Agents only ever reach the open, unlocked vault; every tool answers `vault_locked` otherwise. Revoking works at once; the undo restores the same key for a short time.

**Extension.** See section 7.

## 4. Commands

<!-- commands:start -->
### App

| Command | Scope | Input | Output | Other errors | Built by | Today | What it does |
|---|---|---|---|---|---|---|---|
| `app_info` | app | nothing | `AppInfo` | - | vaults | new | Version, data folder, what this build can do, first run done |
| `app_quit` | app | `{ unsaved?: WhenUnsaved }` | `null` | - | encrypt | new | Quit, as from the tray: the window writes first. Unwritten changes keep the app open unless `unsaved` is "close" |
| `app_settings_get` | app | nothing | `AppSettings` | - | vaults | grows from `preferences_get`, `startup_get` | Settings that belong to the app |
| `app_settings_set` | app | `{ change: Partial<AppSettings> }` | `AppSettings` | - | vaults | grows from `preferences_set`, `startup_set` | Change some app settings; answers all of them |
| `app_open_address` | app | `{ url: string }` | `null` | - | vaults | grows from `open_url` | Open an http(s) address in the default browser |
| `app_reveal_data_folder` | app | nothing | `null` | - | vaults | new | Show the app's data folder in Explorer |
| `app_pick_folder` | app | `{ title?: string; startIn?: string }` | `{ path: string \| null }` | - | vaults | grows from `pdf_choose_folder`, `dialog plugin` | Windows folder chooser; null path when cancelled |
| `app_pick_file` | app | `{ title?: string; extensions?: string[]; save?: boolean; suggestedName?: string }` | `{ path: string \| null }` | - | vaults | grows from `dialog plugin` | Windows open or save chooser; null path when cancelled |
| `update_state` | app | nothing | `UpdateState` | - | update | new | Where the app stands with updating itself. Works while locked |
| `update_check` | app | nothing | `UpdateState` | - | update | new | Check now. Always answers with the state; what went wrong is in its `problem` |
| `update_download` | app | nothing | `UpdateState` | unsupported | update | new | Update now: start the download and answer at once. Progress follows as `update-changed` |
| `update_cancel` | app | nothing | `UpdateState` | - | update | new | Stop the download. The version stays on offer |
| `update_later` | app | nothing | `UpdateState` | - | update | new | Later: no mark for this version in this run |
| `update_install` | app | `{ unsaved?: WhenUnsaved }` | `null` | vault_busy, conflict, unsupported | update | new | Restart to update: the window writes first, then the app closes and the setup file runs. Answers only when refused: running work, or unwritten changes unless `unsaved` is "close" |
| `whats_new` | app | nothing | `WhatsNew` | - | update | new | The version that runs and, when there is news, the version last seen |
| `whats_new_seen` | app | nothing | `null` | - | update | new | The release notes were shown: not again by themselves |
| `browser_connections` | app | nothing | `BrowserConnection[]` | - | vaults | new | Chrome and Edge: registered, connected, last seen |
| `browser_connect` | app | `{ browser: "chrome" \| "edge" }` | `BrowserConnection` | unsupported | vaults | new | Register the native host for a browser and open its store page |
| `browser_disconnect` | app | `{ browser: "chrome" \| "edge" }` | `BrowserConnection` | - | vaults | new | Remove the native host registration for a browser |

### Vaults

| Command | Scope | Input | Output | Other errors | Built by | Today | What it does |
|---|---|---|---|---|---|---|---|
| `vaults_list` | app | nothing | `VaultSummary[]` | - | vaults | grows from `vault_state` | Every listed vault with its state. No clip titles or feed names |
| `session_get` | app | nothing | `Session` | - | vaults | grows from `vault_state` | The open vault, its state and the generation number |
| `vault_scan` | app | `{ path: string }` | `FolderScan` | vault_unavailable | vaults | new | Look at a folder before adding it: files found, already a vault, synced |
| `vault_create` | app | `VaultCreate` | `VaultCreated` | already_exists, weak_passphrase, name_too_long | vaults | grows from `vault_choose` | Make a new vault, encrypted when a passphrase is given |
| `vault_add` | app | `VaultAdd` | `VaultSummary` | already_exists, vault_unavailable | vaults | grows from `vault_choose` | List an existing folder as a vault. Never converts or encrypts anything |
| `obsidian_vaults` | app | nothing | `ObsidianVault[]` | - | vaults | new | The vaults Obsidian knows on this computer, with their number of notes |
| `obsidian_scan` | app | `{ path: string; /** The folder the new vault is made in, for its free space. */ saveIn?: string }` | `ObsidianScan` | vault_unavailable | vaults | new | What an import from Obsidian would bring over, before anything is written |
| `obsidian_import_state` | app | nothing | `ObsidianImport \| null` | - | vaults | new | The import that runs, waits or has just finished; null when there is none |
| `obsidian_import_start` | any listed vault | `{ vaultId } & { path: string; passphrase?: string; /** A new or empty folder of the vault that is open, instead of a new vault. */ into?: string }` | `ObsidianImport \| null` | already_exists, folder_locked, not_found, vault_busy, vault_locked, vault_read_only, vault_unavailable, wrong_secret | vaults | new | Copy a vault of Obsidian into a new, empty vault, or with `into` into a new folder of the open one. Answers at once; progress follows as `obsidian-import` |
| `obsidian_import_pause` | app | nothing | `ObsidianImport \| null` | - | vaults | new | Pause between two files |
| `obsidian_import_resume` | app | `{ passphrase?: string }` | `ObsidianImport \| null` | not_found, wrong_secret | vaults | new | Go on, also after a restart of the app. An encrypted vault then needs its passphrase |
| `obsidian_import_stop` | app | nothing | `ObsidianImport \| null` | - | vaults | new | Stop, and remove the unfinished copy. In a folder of a vault in use, files that were changed since stay. Obsidian's vault is never touched |
| `obsidian_import_retry` | app | `{ passphrase?: string }` | `ObsidianImport \| null` | not_found, wrong_secret | vaults | new | Try the files again that were not copied |
| `obsidian_import_dismiss` | app | nothing | `ObsidianImport \| null` | - | vaults | new | The result was read: forget it |
| `obsidian_import_report` | app | `{ path: string }` | `null` | not_found | vaults | new | Save the result as a text file, outside encrypted vaults |
| `vault_rename` | any listed vault | `{ vaultId } & { name: string }` | `VaultSummary` | not_found, already_exists | vaults | new | New name in the list; the folder on disk keeps its name |
| `vault_remove` | any listed vault | `{ vaultId } & { deleteAppData?: boolean }` | `{ undo: Undo \| null }` | not_found, conflict | vaults | new | Take a vault off the list. Files stay; refused for the open vault |
| `vault_remove_undo` | app | `{ token: string }` | `VaultSummary` | not_found | vaults | new | Put a removed vault back on the list |
| `vault_reveal` | any listed vault | `{ vaultId }` | `null` | not_found, vault_unavailable | vaults | new | Show the vault folder in Explorer |
| `vault_open` | any listed vault | `{ vaultId } & { whenBusy?: SwitchWhenBusy; unsaved?: WhenUnsaved }` | `Session` | not_found, vault_busy, vault_unavailable | vaults | grows from `vault_choose` | Switch the window to this vault. A locked one opens as locked |

### Lock, unlock and waiting clips

| Command | Scope | Input | Output | Other errors | Built by | Today | What it does |
|---|---|---|---|---|---|---|---|
| `vault_lock` | any listed vault | `{ vaultId } & { whenBusy?: SwitchWhenBusy; unsaved?: WhenUnsaved }` | `Session` | vault_busy, unsupported | encrypt | new | Drop the key and close the vault's database |
| `vault_unlock` | any listed vault | `{ vaultId } & { with: Unlock }` | `Session` | wrong_secret, unsupported, cancelled, vault_unavailable | encrypt | new | Unlock with passphrase, recovery key, Windows Hello or the Windows account |
| `passphrase_check` | app | `{ passphrase: string }` | `PassphraseCheck` | - | encrypt | new | Strength of a passphrase while it is typed, for a vault or a protected folder. Nothing is kept |
| `passphrase_change` | open vault | `{ vaultId } & { current: Unlock; next: string }` | `null` | wrong_secret, weak_passphrase | encrypt | new | Wrap the vault secret with a new passphrase |
| `recovery_key_new` | open vault | `{ vaultId } & { current: Unlock }` | `{ recoveryKey: string }` | wrong_secret | encrypt | new | Make a new recovery key. It takes effect at recovery_key_confirm |
| `recovery_key_confirm` | any listed vault | `{ vaultId } & { recoveryKey: string }` | `null` | wrong_secret, not_found, vault_busy | encrypt | new | The owner typed the key back: it now counts. The key of a re-encryption is put in place by a restart, which unwritten changes in the window stop (`vault_busy`, blocker `unsaved`) |
| `recovery_key_cancel` | open vault | `{ vaultId }` | `null` | - | encrypt | new | Keep the old recovery key |
| `device_unlock_set` | open vault | `{ vaultId } & { enabled: boolean; current?: Unlock }` | `LockSettings` | wrong_secret, unsupported | migrate | new | Turn automatic unlock on or off for this Windows account |
| `hello_set` | open vault | `{ vaultId } & { enabled: boolean; current?: Unlock }` | `LockSettings` | wrong_secret, unsupported, cancelled | migrate | new | Turn Windows Hello on or off for this vault on this computer |
| `lock_settings_get` | open vault | `{ vaultId }` | `LockSettings` | - | encrypt | new | Lock after a time, lock with Windows, Hello |
| `lock_settings_set` | open vault | `{ vaultId } & { change: Partial<Pick<LockSettings, "lockAfterMinutes" \| "lockWithWindows">> }` | `LockSettings` | - | encrypt | new | Change the lock timers |
| `draft_keep` | open vault | `DraftKeep` | `null` | not_found | encrypt | new | Keep an unsaved edit in the vault's database: whole text, body and base revision |
| `draft_drop` | open vault | `{ vaultId } & { id: ClipId; draft?: string }` | `null` | - | encrypt | new | Forget a kept draft; with `draft`, only the one with that name |
| `flush_done` | app | `{ token?: number; writing?: boolean; unsaved?: boolean }` | `null` | - | encrypt | new | The window's answers to `flush-now`: at once `writing: true` (it heard and writes), then the result, `unsaved: true` when something could not be written. Without a token: it has started and listens |
| `flush_state` | app | `{ token: number }` | `{ closing: boolean }` | - | encrypt | new | Whether the closing that `flush-now` announced still runs. The window asks before it takes input again without having heard `flush-end` |
| `waiting_clips` | open vault | `{ vaultId }` | `WaitingClip[]` | - | encrypt | new | Clips saved while locked: filed, unknown origin or failed |
| `waiting_clip_get` | open vault | `{ vaultId } & { requestId: string }` | `WaitingClipDetail` | not_found | encrypt | new | Look at one waiting clip of unknown origin |
| `waiting_clip_accept` | open vault | `{ vaultId } & { requestId: string; folder?: FolderPath }` | `WaitingClip` | not_found, name_too_long, folder_locked | encrypt | new | Accept an unknown-origin clip into a folder |
| `waiting_clip_discard` | open vault | `{ vaultId } & { requestId: string }` | `null` | not_found | encrypt | new | Throw a waiting clip away |

### Encryption and migration

| Command | Scope | Input | Output | Other errors | Built by | Today | What it does |
|---|---|---|---|---|---|---|---|
| `encryption_status` | any listed vault | `{ vaultId }` | `EncryptionStatus` | not_found | encrypt | new | None, partial or full; the running job; the last result |
| `encryption_setup` | open vault | `{ vaultId } & { passphrase: string; hello?: boolean }` | `{ recoveryKey: string; helloProblem?: string \| null }` | already_exists, weak_passphrase | migrate | new | Give a plain vault a passphrase and recovery key. Encrypts no file yet |
| `encrypt_check` | open vault | `{ vaultId }` | `EncryptCheck` | - | migrate | new | Checks before encrypting: space, problems, what will change |
| `encrypt_plan` | open vault | `PlanRequest` | `PlanPage` | stale_cursor | migrate | new | The files that will change, are uncertain, or stay untouched |
| `encrypt_start` | open vault | `EncryptStart` | `Job` | vault_busy, conflict | migrate | new | Start or continue encrypting existing files. The app restarts for it, which unwritten changes in the window stop (`vault_busy`, blocker `unsaved`) |
| `decrypt_start` | open vault | `{ vaultId } & { current: Unlock }` | `Job` | wrong_secret, vault_busy | migrate | new | Stop encrypting this vault: back to plain Markdown in place |
| `rekey_start` | open vault | `{ vaultId } & { current: Unlock; next: string }` | `Job` | wrong_secret, weak_passphrase, vault_busy | migrate | new | Re-encrypt everything with a new key |
| `export_plain_start` | open vault | `{ vaultId } & { folder: string }` | `Job` | vault_busy, already_exists | migrate | new | Write a plain Markdown copy into a folder the owner chose |
| `migration_files` | open vault | `MigrationFilesRequest` | `Page<MigrationFile>` | stale_cursor | migrate | new | Files of the last run by outcome, with the reason |
| `migration_retry` | open vault | `{ vaultId } & { paths: string[] }` | `Job` | vault_busy | migrate | new | Try failed files again |
| `migration_dismiss` | open vault | `{ vaultId }` | `null` | - | migrate | new | Forget the last result |
| `jobs_list` | vault optional | `{ vaultId?: VaultId }` | `Job[]` | - | vaults | grows from `pdf_status` | Long work that is running or paused |
| `job_pause` | app | `{ jobId: JobId }` | `Job` | not_found, unsupported | migrate | new | Pause a job that can pause |
| `job_resume` | app | `{ jobId: JobId }` | `Job` | not_found, vault_locked, folder_locked | migrate | new | Continue a paused job |
| `job_cancel` | app | `{ jobId: JobId }` | `Job` | not_found | vaults | grows from `pdf_cancel` | Stop a job. A migration stops between two files |

### Folders

| Command | Scope | Input | Output | Other errors | Built by | Today | What it does |
|---|---|---|---|---|---|---|---|
| `folders_tree` | open vault | `{ vaultId }` | `FolderTree` | - | vaults | grows from `clips_folders` | Every folder with counts, default and recent folders |
| `folder_add` | open vault | `{ vaultId } & { path: FolderPath }` | `FolderTree` | already_exists, name_too_long, vault_read_only, folder_locked | vaults | grows from `folder_create` | New folder. Refused inside a locked protected folder |
| `folder_rename` | open vault | `{ vaultId } & { path: FolderPath; name: string }` | `FolderTree` | not_found, already_exists, name_too_long, vault_read_only | vaults | new | Rename a folder |
| `folder_move` | open vault | `{ vaultId } & { path: FolderPath; parent: FolderPath }` | `FolderTree` | not_found, already_exists, conflict, vault_read_only | vaults | new | Move a folder under another; a move into itself is refused, and so is one into or out of a protected folder (`conflict`) |
| `folder_delete` | open vault | `{ vaultId } & { path: FolderPath }` | `FolderTree` | not_found, conflict, vault_read_only | vaults | grows from `folder_remove` | Remove a folder. Its clips move to Inbox; no file is deleted. A protected folder goes only when it holds no clips (`conflict`) |
| `folder_set_default` | open vault | `{ vaultId } & { path: FolderPath }` | `FolderTree` | not_found | vaults | new | Use this folder for the next clip |
| `folder_reveal` | open vault | `{ vaultId } & { path: FolderPath }` | `null` | not_found | vaults | new | Show the folder in Explorer |
| `folder_protect_check` | open vault | `{ vaultId } & { path: FolderPath }` | `FolderProtectCheck` | not_found, folder_locked | migrate | new | What protecting this folder would seal, and what stops it. Writes nothing |
| `folder_protect_setup` | open vault | `{ vaultId } & { path: FolderPath; password: string; hello?: boolean }` | `{ recoveryKey: string }` | not_found, already_exists, conflict, weak_passphrase, unsupported, vault_busy, folder_locked, vault_read_only | migrate | new | Take the folder's password and show its recovery key. Nothing is on disk yet |
| `folder_protect_start` | open vault | `{ vaultId } & { path: FolderPath; recoveryKey: string; include?: string[] }` | `Job` | not_found, wrong_secret, conflict, vault_busy, vault_read_only | migrate | new | The owner typed the recovery key back: write the key files and seal the folder's files as a job |
| `folder_protect_cancel` | open vault | `{ vaultId } & { path: FolderPath }` | `null` | - | migrate | new | Forget a password and recovery key that were not confirmed |
| `folder_unlock` | open vault | `{ vaultId } & { path: FolderPath; with: Unlock }` | `FolderTree` | not_found, wrong_secret, unsupported, folder_damaged | encrypt | new | Open a protected folder with its password, recovery key or Windows Hello. A paused job of the folder goes on |
| `folder_lock` | open vault | `{ vaultId } & { path: FolderPath; unsaved?: WhenUnsaved }` | `Session` | not_found, vault_busy | encrypt | new | Drop the folder's key: the window writes first, a job of the folder pauses, and the session gets a higher generation |
| `folder_protection_status` | open vault | `{ vaultId } & { path: FolderPath }` | `FolderProtectionStatus` | not_found | encrypt | new | State, progress, last result and Hello of one protected folder, locked or open |
| `folder_password_change` | open vault | `{ vaultId } & { path: FolderPath; current: Unlock; next: string }` | `null` | not_found, wrong_secret, weak_passphrase, folder_locked, folder_damaged | encrypt | new | Wrap the folder's key with a new password |
| `folder_recovery_new` | open vault | `{ vaultId } & { path: FolderPath; current: Unlock }` | `{ recoveryKey: string }` | not_found, wrong_secret, folder_locked, folder_damaged | encrypt | new | Make a new recovery key for the folder. It takes effect at folder_recovery_confirm |
| `folder_recovery_confirm` | open vault | `{ vaultId } & { path: FolderPath; recoveryKey: string }` | `null` | not_found, wrong_secret | encrypt | new | The owner typed the folder's new recovery key back: it now counts |
| `folder_recovery_cancel` | open vault | `{ vaultId } & { path: FolderPath }` | `null` | not_found | encrypt | new | Keep the folder's old recovery key |
| `folder_hello_set` | open vault | `{ vaultId } & { path: FolderPath; enabled: boolean; current?: Unlock }` | `FolderProtectionStatus` | not_found, wrong_secret, unsupported, cancelled, folder_locked, folder_damaged | migrate | new | Turn Windows Hello on or off for this folder on this computer |
| `folder_unprotect_start` | open vault | `{ vaultId } & { path: FolderPath; current: Unlock }` | `Job` | not_found, wrong_secret, vault_busy, folder_locked, folder_damaged, vault_read_only | migrate | new | Remove the protection as a job: the folder must be open and its secret is asked again |
| `folder_arrivals_retry` | app | nothing | `null` | - | encrypt | new | Try the notes that wait to be encrypted again now |
| `folder_job_files` | open vault | `{ vaultId } & PageRequest & { path: FolderPath; group: MigrationOutcome }` | `Page<MigrationFile>` | not_found, stale_cursor, folder_locked | migrate | new | Files of the folder's last run by outcome, with the reason |

### Clips: lists with paging, reading and editing, properties

| Command | Scope | Input | Output | Other errors | Built by | Today | What it does |
|---|---|---|---|---|---|---|---|
| `clips_page` | open vault | `ClipsPageRequest` | `ClipPage` | stale_cursor | vaults | grows from `clips_query`, `clips_cards`, `clips_list` | One page of clips, filtered, searched and sorted, with counts |
| `clips_groups` | open vault | `{ vaultId } & { query: ClipQuery; by: ClipGroupBy }` | `ClipGroup[]` | - | vaults | new | Board columns or timeline days of a query, with counts |
| `clip_get` | open vault | `{ vaultId } & { id: ClipId; markRead?: boolean }` | `ClipDocument` | not_found | encrypt | grows from `clip_read` | One clip: text, properties, links, pictures, revision |
| `clip_save` | open vault | `ClipSave` | `ClipSaved` | not_found, conflict, vault_read_only, name_too_long | encrypt | grows from `clip_edit` | Save text and properties if the file is unchanged |
| `clip_pictures_get` | open vault | `PicturesGet` | `PicturesGot` | not_found, conflict, vault_read_only, unsupported | encrypt | new | Get pictures: copy the web pictures of a clip into the vault, whatever `keepPictures` says. `unsupported` when pictures are switched off for the app |
| `clip_create` | open vault | `ClipCreate` | `ClipDocument` | vault_read_only, name_too_long, folder_locked | encrypt | new | New own note |
| `clip_from_address` | open vault | `{ vaultId } & { url: string; folder?: FolderPath }` | `ClipDocument` | offline, unsupported, vault_read_only, folder_locked | encrypt | new | Clip a page from its address, without the browser |
| `clips_mark` | open vault | `{ vaultId } & { ids: ClipId[]; read: boolean }` | `{ changed: ClipId[] }` | - | vaults | grows from `clips_set_read` | Mark clips read or unread |
| `clips_move_to` | open vault | `{ vaultId } & { ids: ClipId[]; folder: FolderPath; confirmedFrom?: Record<ClipId, FolderPath> }` | `MoveResult` | not_found, vault_read_only, folder_locked | encrypt | grows from `clips_move` | Move clips to a folder |
| `clips_remove` | open vault | `{ vaultId } & { ids: ClipId[] }` | `DeleteResult` | vault_read_only | encrypt | grows from `clips_delete` | Delete clips; kept 30 days, with undo |
| `clips_remove_undo` | open vault | `{ vaultId } & { token: string }` | `{ restored: number }` | not_found | encrypt | grows from `clips_restore` | Undo a deletion, folder change or clip move |
| `clips_set_category` | open vault | `{ vaultId } & { ids: ClipId[]; categoryId: CategoryId \| null }` | `{ changed: ClipId[] }` | not_found | vaults | grows from `classifier_set_clip_label`, `classifier_remove_clip_label` | Set or clear the category; also accepts a suggestion |
| `clip_suggestion_dismiss` | open vault | `{ vaultId } & { id: ClipId }` | `null` | not_found | vaults | new | Say no to the suggested category |
| `clip_progress_set` | open vault | `{ vaultId } & { id: ClipId; progress: number }` | `null` | - | vaults | new | Remember how far a clip was read |
| `clip_show_in_folder` | open vault | `{ vaultId } & { id: ClipId }` | `null` | not_found | vaults | grows from `clip_reveal` | Show the clip's file in Explorer |
| `clip_picture_add` | open vault | `PictureAdd` | `Attachment` | not_found, vault_read_only | encrypt | new | Put a picture beside a clip, for the editor |
| `clip_picture_save_copy` | open vault | `{ vaultId } & { id: ClipId; target: string; path: string }` | `null` | not_found | encrypt | grows from `clip_open_attachment` | Save a plain copy of a picture where the owner chose |
| `trash_reveal` | open vault | `{ vaultId }` | `null` | - | vaults | grows from `deleted_clips_reveal` | Show the deleted clips folder |
| `tags_list` | open vault | `{ vaultId }` | `TagCount[]` | - | vaults | new | Every tag with its number of clips |
| `other_notes` | open vault | `{ vaultId }` | `OtherNote[]` | - | vaults | new | Markdown notes the app did not make |
| `other_note_get` | open vault | `{ vaultId } & { id: string }` | `{ note: OtherNote; markdown: string }` | not_found | vaults | new | Read one such note. It is never changed |

### Links between clips

| Command | Scope | Input | Output | Other errors | Built by | Today | What it does |
|---|---|---|---|---|---|---|---|
| `clip_titles` | open vault | `ClipTitlesRequest` | `LinkRef[]` | - | vaults | new | Clips whose title fits the typed text, for the link dialog |
| `clip_links` | open vault | `{ vaultId } & { id: ClipId }` | `ClipLinks` | not_found | vaults | new | Links to and from a clip |
| `clip_by_title` | open vault | `{ vaultId } & { title: string; relativePath?: string; /** Path of the note that names it: of several clips with this title the nearest one is meant. */ from?: string }` | `LinkRef \| null` | - | vaults | new | Match the logical Markdown path if given, otherwise the exact title, or null |

### Saved views

| Command | Scope | Input | Output | Other errors | Built by | Today | What it does |
|---|---|---|---|---|---|---|---|
| `views_list` | open vault | `{ vaultId } & { kind: ViewKind }` | `SavedView[]` | - | vaults | new | Saved views of clips or of articles, in tab order |
| `view_save` | open vault | `{ vaultId } & { view: ViewDraft }` | `SavedView` | not_found, already_exists | vaults | new | Make or change a saved view |
| `view_delete` | open vault | `{ vaultId } & { id: string }` | `SavedView[]` | not_found, conflict | vaults | new | Delete a view; the last one of a kind stays |
| `views_order` | open vault | `{ vaultId } & { kind: ViewKind; ids: string[] }` | `SavedView[]` | - | vaults | new | Order of the view tabs |
| `layout_get` | open vault | `{ vaultId }` | `{ layout: Record<string, unknown> \| null }` | - | vaults | new | The window's tabs, splits and sizes for this vault, or null |
| `layout_set` | open vault | `{ vaultId } & { layout: Record<string, unknown> \| null }` | `null` | - | vaults | new | Keep the window's tabs for this vault in its database; null forgets them |

### Canvas

| Command | Scope | Input | Output | Other errors | Built by | Today | What it does |
|---|---|---|---|---|---|---|---|
| `canvases_list` | open vault | `{ vaultId }` | `CanvasSummary[]` | - | vaults | new | Canvases with a small picture each; first is the whole library |
| `canvas_get` | open vault | `{ vaultId } & { id: string }` | `Canvas` | not_found | vaults | new | One canvas with the cards it points at |
| `canvas_create` | open vault | `CanvasCreate` | `Canvas` | already_exists | vaults | new | New canvas, empty or from clips or a folder |
| `canvas_save` | open vault | `CanvasSave` | `{ revision: number }` | not_found, conflict, unsupported | vaults | new | Save nodes, groups, edges and the view |
| `canvas_rename` | open vault | `{ vaultId } & { id: string; name: string }` | `CanvasSummary` | not_found, already_exists | vaults | new | Rename a canvas |
| `canvas_delete` | open vault | `{ vaultId } & { id: string; expectedRevision?: number \| null }` | `null` | not_found, conflict | vaults | new | Delete a canvas, or only at the revision named. Clips stay |

### Categories

| Command | Scope | Input | Output | Other errors | Built by | Today | What it does |
|---|---|---|---|---|---|---|---|
| `categories_list` | open vault | `{ vaultId }` | `Category[]` | - | vaults | grows from `categories_overview`, `classifier_list_categories` | Categories with their clips, feeds and unread |
| `category_add` | open vault | `{ vaultId } & { name: string }` | `Category` | already_exists | vaults | grows from `classifier_create_category` | New category |
| `category_rename` | open vault | `{ vaultId } & { id: CategoryId; name: string }` | `Category` | not_found, already_exists | vaults | grows from `classifier_rename_category`, `feeds_rename_category` | Rename a category |
| `category_delete` | open vault | `{ vaultId } & { id: CategoryId; moveFeedsTo?: CategoryId \| null }` | `Category[]` | not_found, conflict | vaults | grows from `classifier_delete_category` | Delete a category; its feeds move; the last one stays |

### Feeds

| Command | Scope | Input | Output | Other errors | Built by | Today | What it does |
|---|---|---|---|---|---|---|---|
| `feeds_list` | open vault | `{ vaultId }` | `Feed[]` | - | vaults | grows from `subscriptions_list` | Followed feeds with state and unread |
| `feeds_counts` | open vault | `{ vaultId }` | `FeedCounts` | - | vaults | grows from `reader_counts` | Unread, read later, starred, failing, last check |
| `feed_find` | open vault | `{ vaultId } & { url: string }` | `FeedCandidate[]` | offline, not_found | vaults | grows from `discover`, `validate_candidate` | Find the feeds of a site or address |
| `feed_follow` | open vault | `FeedFollow` | `Feed` | already_exists, offline | vaults | grows from `subscription_add` | Check that exact address, then follow it |
| `feed_change` | open vault | `{ vaultId } & { id: FeedId; change: FeedChange }` | `Feed` | not_found, already_exists | vaults | grows from `subscription_update`, `feed_change_url`, `feed_set_category` | Rename, move, change interval or address |
| `feed_unfollow` | open vault | `{ vaultId } & { id: FeedId }` | `{ undo: Undo \| null }` | not_found | vaults | grows from `subscription_remove` | Unfollow; its articles go, clips stay |
| `feed_unfollow_undo` | open vault | `{ vaultId } & { token: string }` | `Feed` | not_found | vaults | new | Follow again with the old articles |
| `feeds_check` | open vault | `{ vaultId } & { ids?: FeedId[] }` | `Job` | offline, not_found | vaults | grows from `poll_feed` | Check some or all feeds now |
| `opml_preview` | open vault | `{ vaultId } & { path: string }` | `OpmlPreview` | not_found | vaults | new | Read an OPML file and say what is new |
| `opml_import` | open vault | `{ vaultId } & { path: string; urls?: string[] }` | `OpmlImported` | not_found | vaults | grows from `feeds_import` | Follow the new feeds of an OPML file |
| `opml_export` | open vault | `{ vaultId } & { path: string }` | `{ feeds: number }` | - | vaults | grows from `feeds_export` | Write the feed list as OPML. That file is plain |

### Articles, layouts and grouping

| Command | Scope | Input | Output | Other errors | Built by | Today | What it does |
|---|---|---|---|---|---|---|---|
| `articles_page` | open vault | `ArticlesPageRequest` | `ArticlePage` | stale_cursor | vaults | grows from `articles_query`, `articles_cards`, `list_entries` | One page of articles for a scope, with counts |
| `articles_groups` | open vault | `{ vaultId } & { query: ArticleQuery; by: ArticleGroupBy }` | `ArticleGroup[]` | - | vaults | new | Groups by feed or by date, with counts |
| `article_get` | open vault | `{ vaultId } & { id: ArticleId; markRead?: boolean }` | `ArticleDocument` | not_found | vaults | grows from `article_open`, `article_filing` | One article with its text and filing advice |
| `articles_mark` | open vault | `{ vaultId } & { ids: ArticleId[]; read: boolean }` | `{ changed: ArticleId[] }` | - | vaults | grows from `articles_set_read`, `mark_read` | Mark articles read or unread |
| `articles_mark_all` | open vault | `MarkAllRead` | `{ changed: number; undo: Undo \| null }` | - | vaults | new | Mark a whole scope read, optionally only older ones |
| `articles_mark_undo` | open vault | `{ vaultId } & { token: string }` | `{ changed: number }` | not_found | vaults | new | Undo a mark-all |
| `article_flag` | open vault | `{ vaultId } & { id: ArticleId; flag: "later" \| "starred"; on: boolean }` | `null` | not_found | vaults | grows from `bookmark_set`, `favorite_set` | Read later or star |
| `article_clip` | open vault | `{ vaultId } & { id: ArticleId; folder?: FolderPath }` | `ClippedArticle` | not_found, vault_read_only, name_too_long, folder_locked | encrypt | grows from `save_feed_clip`, `article_file` | File a copy of an article as a clip |
| `article_clip_undo` | open vault | `{ vaultId } & { token: string }` | `null` | not_found | encrypt | grows from `article_unfile` | Take that copy back |

### Home

| Command | Scope | Input | Output | Other errors | Built by | Today | What it does |
|---|---|---|---|---|---|---|---|
| `home_overview` | open vault | `{ vaultId }` | `HomeOverview` | - | vaults | grows from `home_get_snapshot` | Everything Home shows in one answer |
| `home_plan` | open vault | `{ vaultId } & { minutes: number }` | `ReadingPlan` | - | vaults | new | Up to five articles that fit the time |
| `home_skip` | open vault | `{ vaultId } & { articleId: ArticleId }` | `null` | - | vaults | grows from `home_dismiss` | Do not suggest this article again |

### Search and search words

| Command | Scope | Input | Output | Other errors | Built by | Today | What it does |
|---|---|---|---|---|---|---|---|
| `search_page` | open vault | `SearchRequest` | `SearchPage` | stale_cursor | vaults | grows from `library_search` | Search clips and articles, 20 at a time |
| `search_words` | open vault | `{ vaultId }` | `SearchWordHelp[]` | - | vaults | new | The search words with examples from this vault |
| `switcher_find` | open vault | `{ vaultId } & { text: string; limit?: number }` | `SwitcherItem[]` | - | vaults | new | Quick switcher: folders, clips, views, canvases, notes, feeds, articles |
| `searches_list` | open vault | `{ vaultId }` | `SavedSearch[]` | - | vaults | new | Saved searches of this vault, newest first |
| `search_save` | open vault | `{ vaultId } & { text: string; scope: SearchScope }` | `SavedSearch[]` | conflict | vaults | new | Keep a search; the same one is not kept twice; at most 50; answers the list |
| `search_delete` | open vault | `{ vaultId } & { id: string }` | `SavedSearch[]` | not_found | vaults | new | Forget a saved search; answers the list |

### Settings per vault

| Command | Scope | Input | Output | Other errors | Built by | Today | What it does |
|---|---|---|---|---|---|---|---|
| `vault_settings_get` | open vault | `{ vaultId }` | `VaultSettings` | - | vaults | grows from `preferences_get` | Settings kept with this vault |
| `vault_settings_set` | open vault | `{ vaultId } & { change: Partial<VaultSettings> }` | `VaultSettings` | - | vaults | grows from `preferences_set` | Change some vault settings; answers all of them |
| `learning_clear` | open vault | `{ vaultId }` | `{ undo: Undo \| null }` | - | vaults | grows from `classifier_clear_activity` | Clear the reading history |
| `learning_reset` | open vault | `{ vaultId }` | `{ undo: Undo \| null }` | - | vaults | grows from `classifier_reset` | Reset suggestions |
| `learning_undo` | open vault | `{ vaultId } & { token: string }` | `null` | not_found | vaults | new | Undo a clear or reset |

### Plugins

| Command | Scope | Input | Output | Other errors | Built by | Today | What it does |
|---|---|---|---|---|---|---|---|
| `plugins_list` | vault optional | `{ vaultId?: VaultId }` | `PluginSummary[]` | - | plugins | grows from `plugins_overview`, `plugin_list` | Installed plugins and their state in the named vault |
| `plugin_get` | vault optional | `{ vaultId?: VaultId; pluginId: PluginId }` | `PluginDetail` | not_found | plugins | grows from `plugin_review` | One plugin's page: permissions, places, forms, update |
| `plugin_add_folder` | app | `{ folder: string }` | `PluginSummary` | already_exists | plugins | grows from `plugin_install_from_folder` | Add a plugin from a folder. Not checked; starts off |
| `plugin_set_enabled` | app | `{ pluginId: PluginId; enabled: boolean }` | `PluginSummary` | not_found, plugin_failed | plugins | grows from `plugin_enable`, `plugin_disable` | Turn a plugin on or off for the app |
| `plugin_delete` | app | `{ pluginId: PluginId }` | `{ undo: Undo \| null }` | not_found, not_allowed | plugins | grows from `plugin_uninstall` | Remove a plugin and its settings |
| `plugin_delete_undo` | app | `{ token: string }` | `PluginSummary` | not_found | plugins | new | Put a removed plugin back |
| `plugin_allow` | open vault | `PluginAllow` | `PluginDetail` | not_found, conflict | plugins | grows from `plugin_enable_with_approval` | Allow a plugin in this vault, once or always |
| `plugin_take_back` | open vault | `{ vaultId } & { pluginId: PluginId }` | `PluginDetail` | not_found | plugins | new | Take the permission back for this vault |
| `plugin_update_check` | app | `{ pluginId?: PluginId }` | `PluginSummary[]` | offline, catalog_unavailable | plugins | new | Look for newer versions; answers only the plugins that have one |
| `plugin_update` | vault optional | `{ pluginId: PluginId; vaultId?: VaultId; allowMore?: PluginAllow }` | `PluginDetail` | not_found, not_allowed, offline, plugin_failed | plugins | new | Install an update; one that wants more needs allowMore |
| `plugin_settings_set` | vault optional | `{ vaultId?: VaultId; pluginId: PluginId; values: FieldValues }` | `FieldValues` | not_found, vault_locked | plugins | new | Save a plugin's settings, checked against its fields |
| `plugin_options_remember` | open vault | `{ vaultId } & { pluginId: PluginId; values: FieldValues \| null }` | `null` | not_found | plugins | new | Keep or forget the options for next time |
| `contributions` | open vault | `{ vaultId }` | `Record<Place, Contribution[]>` | - | plugins | grows from `folder_actions_list` | What plugins offer in each place, here and now |
| `contribution_pin` | app | `{ place: Place; pluginId: PluginId; command: string; pinned: boolean }` | `null` | not_found, conflict | plugins | new | Pin a plugin command to a bar, at most four |
| `plugin_run` | open vault | `PluginRun` | `RunResult` | not_found, not_allowed, plugin_failed, cancelled | plugins | new | Run a plugin command and get its one result; not_allowed when it has no permission in this vault |
| `plugin_run_cancel` | app | `{ runId: string }` | `null` | - | plugins | new | Stop a running command; its result is dropped |
| `plugin_preview` | open vault | `PluginPreviewRequest` | `PluginPreview` | not_found, not_allowed | plugins | grows from `pdf_preview` | Ask a plugin to draw its preview; cleaned by the hub |
| `plugin_file_save` | app | `{ fileId: string; path: string }` | `{ path: string }` | not_found, already_exists | plugins | new | Write a finished plugin file where the owner chose |

### Catalog

| Command | Scope | Input | Output | Other errors | Built by | Today | What it does |
|---|---|---|---|---|---|---|---|
| `catalog_status` | app | nothing | `CatalogStatus` | - | plugins | new | Configured or not, fresh, offline or expired |
| `catalog_refresh` | app | nothing | `CatalogStatus` | catalog_unavailable, offline | plugins | new | Fetch and check the signed index |
| `catalog_page` | app | `CatalogRequest` | `CatalogPage` | catalog_unavailable, stale_cursor | plugins | new | Search the catalog on this computer |
| `catalog_entry` | app | `{ pluginId: PluginId }` | `CatalogDetail` | catalog_unavailable, not_found, offline | plugins | new | One catalog plugin with its write-up |
| `catalog_install` | app | `{ pluginId: PluginId; version?: string }` | `Job` | catalog_unavailable, offline, not_found, already_exists, not_allowed | plugins | new | Download, check and install; it starts off |

### Save as PDF

| Command | Scope | Input | Output | Other errors | Built by | Today | What it does |
|---|---|---|---|---|---|---|---|
| `pdf_plan` | open vault | `{ vaultId } & { source: PdfSource }` | `PdfPlan` | not_found, not_allowed | encrypt | grows from `pdf_prepare` | What a PDF of these clips would hold and where it goes |
| `pdf_pages` | open vault | `{ vaultId } & { title: string; clipIds: ClipId[]; look: PdfLook; clipId: ClipId }` | `PdfPages` | not_found, not_allowed | encrypt | grows from `pdf_preview` | Cleaned pages for the preview |
| `pdf_make` | open vault | `PdfOrder` | `PdfStarted` | vault_busy, not_allowed | encrypt | grows from `pdf_start` | Start making the PDF |
| `pdf_job` | open vault | `{ vaultId }` | `PdfJob \| null` | - | encrypt | grows from `pdf_status` | The PDF job of this vault, if any |
| `pdf_stop` | open vault | `PdfJobRef` | `PdfJob \| null` | - | encrypt | grows from `pdf_cancel` | Stop it; no PDF is written |
| `pdf_again` | open vault | `PdfJobRef` | `PdfJob` | not_found | encrypt | grows from `pdf_retry` | Make the same PDF again |
| `pdf_show` | open vault | `PdfJobRef & { how: "open" \| "reveal" }` | `null` | not_found | encrypt | grows from `pdf_open`, `pdf_reveal` | Open the PDF or show it in its folder |

### AI agents

| Command | Scope | Input | Output | Other errors | Built by | Today | What it does |
|---|---|---|---|---|---|---|---|
| `agents_get` | app | nothing | `AgentAccess` | - | encrypt | grows from `agent_access_get` | Server state, address and keys |
| `agents_set` | app | `{ enabled?: boolean; port?: number }` | `AgentAccess` | - | encrypt | grows from `agent_access_set_enabled`, `agent_access_set_port` | Turn the server on or off, change the port |
| `agent_key_add` | app | `{ name: string; acts: AgentAct[]; vaults: VaultId[]; scopes: AgentScopeInput[] }` | `AgentKeyCreated` | stale | encrypt | grows from `agent_key_create` | Make a key for some folders of its vaults; the secret is given once |
| `agent_key_change` | app | `{ id: string; acts?: AgentAct[]; vaults?: VaultId[]; scopes?: AgentScopeInput[] }` | `AgentAccess` | not_found, stale | encrypt | new | Change what a key may do, in which vaults and in which folders |
| `agent_key_remove` | app | `{ id: string }` | `{ access: AgentAccess; undo: Undo \| null }` | not_found | encrypt | grows from `agent_key_revoke` | Revoke a key at once; undo for a short time |
| `agent_key_remove_undo` | app | `{ token: string }` | `AgentAccess` | not_found | encrypt | new | Make a revoked key work again |
| `agent_client_setup` | app | `{ client: AgentClient }` | `null` | unsupported | encrypt | grows from `agent_open_editor` | Open the editor's own add-server link |
<!-- commands:end -->

## 5. Events

Tauri events from the hub to the window. An event says that something changed; the window asks again for what it shows.

<!-- events:start -->
| Event | Payload | Built by | Today | When |
|---|---|---|---|---|
| `session-changed` | `Session` | vaults | new | Open, locked, unlocked, switching, unavailable |
| `vaults-changed` | `{ vaults: VaultSummary[] }` | vaults | new | The list of vaults or one vault's state changed |
| `vault-data-changed` | `{ vaultId: VaultId; generation: number; kinds: ChangeKind[]; clipIds?: ClipId[]; folder?: FolderPath }` | vaults | grows from `library-changed` | Lists inside the open vault changed |
| `clip-changed-outside` | `{ vaultId: VaultId; id: ClipId }` | encrypt | new | A clip's file changed on disk |
| `feeds-counts` | `{ vaultId: VaultId; counts: FeedCounts }` | vaults | grows from `library-changed` | Unread numbers and feed check state |
| `job-changed` | `{ job: Job }` | vaults | grows from `pdf-job-changed` | Progress of PDF, migration, export, feed check, install |
| `obsidian-import` | `ObsidianImport \| null` | vaults | new | The import of a vault from Obsidian moved on, waits or ended |
| `folder-arrivals` | `FolderArrivals` | encrypt | new | Notes put into a protected folder are being encrypted |
| `waiting-clips` | `{ vaultId: VaultId; waiting: number; unknownOrigin: number }` | encrypt | new | Clips saved while locked |
| `lock-soon` | `{ vaultId: VaultId; seconds: number }` | encrypt | new | Automatic lock is about to happen |
| `flush-now` | `{ token: number; reason?: FlushReason; /** The closing goes on whatever the answer ("Close anyway"). */ anyway?: boolean }` | encrypt | new | Write what is unsaved now: the vault is about to close |
| `flush-end` | `{ token: number }` | encrypt | new | The closing that flush-now announced has ended |
| `browser-changed` | `{ connections: BrowserConnection[] }` | vaults | new | A browser connected or disconnected |
| `plugins-changed` | `{ pluginId: PluginId \| null }` | plugins | new | Installed plugins or their state changed |
| `catalog-changed` | `{ status: CatalogStatus }` | plugins | new | The catalog was fetched, went offline or expired |
| `open-request` | `{ vaultId: VaultId \| null; view: "clip" \| "feeds" \| "home" \| "settings" \| "unlock"; itemId: string \| null }` | vaults | grows from `library-open` | Show a clip, the feeds, or the unlock screen |
| `app-settings-changed` | `Record<string, never>` | vaults | new | App settings changed, for example the theme from the tray |
| `update-changed` | `UpdateState` | update | new | Where the app stands with updating itself |
<!-- events:end -->

## 6. What works while locked

| Caller | While the vault is locked |
|---|---|
| Window | `session_get`, `vaults_list`, `vault_unlock`, `vault_open` (another vault), `vault_rename`, `vault_reveal`, `encryption_status`, app commands, `agents_get`, `plugins_list` without a vault. Everything of scope "open vault" answers `vault_locked`. |
| Extension | Saves and feed subscriptions go to the encrypted inbox and answer `waiting: true`. Lookup answers `locked: true` and nothing else. Folder names may be listed. See section 7. |
| Agents | Every tool answers `vault_locked`, with no titles or folder names. |
| Plugins | No runs, previews, events or stored state. Running ones are stopped at lock. |
| Feeds | Paused. |
| Jobs | A migration pauses at lock and needs the vault unlocked to continue (`job_resume` gives `vault_locked`). A PDF is cancelled by an automatic lock. |

## 7. Extension and hub (`packages/contracts`)

All changes are additions to bridge protocol 1; the old extension keeps working with the new hub and the new extension with the old hub. Full wording: `packages/contracts/BRIDGE-VAULTS.md` and the schemas.

| Addition | Shape | Built by |
|---|---|---|
| What the hub can do | `hub.status` gains optional `vaultId`, `vaultName`, `locked`, `features` | vaults (hub), extension |
| Vault list | `vault.list` → `vault.list.result` with id, name, open, encrypted, locked, available, waiting per vault. No paths. | vaults, extension |
| Target vault | Optional `vaultId` on `clip.save`, `feed.subscribe`, `listFolders`, `listDestinations`, `page.lookup`, `clip.undo`, `operationStatus`, `app.open`. Left out: the open vault. | vaults, extension |
| Saved while locked | `clip.result` and `feed.result` may carry `waiting: true`; `page.lookup.result` and `listFolders.result` may carry `locked: true` | encrypt, extension |
| Errors | `vault_locked`, `vault_changed`, `vault_unknown` | vaults, encrypt |
| Waiting clips | `waiting.list` → `waiting.list.result`: a count and items without titles | encrypt, extension |
| Feed count | `feed.count` → `feed.count.result`: feeds, unread, failing, and the feed rows for the popup; nothing while locked | vaults, extension |

The extension stores vault ids and names, never paths. It reads `features` from `hub.status` and sends none of the new fields or messages to a hub that does not list them.

## 8. Decisions made here

1. **One command surface** uses a single request shape for the window and mock.
2. **The vault id is explicit in every request**, not held by the client. A view that still shows the vault that was left gets `vault_changed` instead of data from the wrong vault.
3. **Cursor paging** replaces "all ids first, cards later". With 5,000 clips an id list is still small, but a cursor lets the hub page straight from the encrypted index and keeps one model for clips, articles, search, catalog and migration files.
4. **Saved views, canvases and per-vault settings live in the vault's database**, for the reasons in section 2.
5. **`clip_save` sends the whole body.** Byte-for-byte keeping of untouched text is the editor's promise (it edits the Markdown text itself); the hub compares decrypted text to decide whether anything changed.
6. **Renaming a clip rewrites links to it.** The design resolves links by exact title and shows nothing for a rename. Without rewriting, a rename would break links silently.
7. **Agent keys name their vaults** (`AgentKey.vaults`). The design has no control for it; the encryption plan lists "which agents may use this vault" as vault data. `features.agentVaultAccess` lets the screen hide it until built.
8. **Undo for revoking an agent key** is in the design. The contract revokes at once and lets the hub restore the same key for a short time; if the hub part finds that unsafe, it answers `undo: null` and the screen shows no Undo.
9. **`clip_from_address`** ("Clip from an address" on Home) needs the hub to fetch and convert a page, which no part owns. It is in the contract behind `features.clipFromAddress`; while false, Home does not show the field.
10. **Decrypt in place and re-key** have commands but no drawn screens; they reuse the encrypt job screens.
11. **First run:** a new vault is encrypted (build plan). `vault_create` without a passphrase stays possible for "Cancel on a new vault: created without encryption" in the design.
12. **Bridge `feed.count`** also carries the feed rows the popup's Feeds tab shows, so one message serves that tab.

## 9. Commands and events of the earlier window

The old commands and events are no longer registered. The classifier wire fixtures remain in the test build.

<!-- legacy:start -->
None.
<!-- legacy:end -->

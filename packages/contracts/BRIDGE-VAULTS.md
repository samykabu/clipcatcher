# Bridge protocol v1: several vaults

These are additions to bridge protocol v1. `protocolVersion` stays `1`. Nothing was removed and no required field changed, so an older extension and an older hub keep working with each other and with a new peer.

The schemas are in `schemas/bridge/v1/`, the TypeScript types in `src/index.ts`, and the examples in `fixtures/bridge-v1/` (`envelope-hub-status-vault-*`, `envelope-vault-list*`, `envelope-target-*`, `envelope-error-vault-*`, `envelope-waiting-list*`, `envelope-feed-count*`).

## The rule for old peers

- The new extension omits the optional status client. The new native host leaves the v0.1.0 extension’s explicit client unchanged and marks only client-less status with the existing v1 `client: "native-host"` value. The hub keeps status to the original four fields for unmarked requests, including extension requests relayed unchanged by v0.1.0.
- The hub says what it can do in `hub.status.features`. An older hub leaves `features` out.
- A new extension sends a new field or message type only when the hub lists the matching feature.
- An older host or hub that receives a new type, or a known type with a `vaultId`, answers the error `invalid_request`. The extension then carries on without the feature.
- The hub adds the new result fields (`vaultId`, `waiting`, `locked`) only for an extension that sent a `vaultId` or asked `vault.list`. An older extension never receives them.
- An older extension shows an error code it does not know as `internal`.

| Feature | What it covers |
|---|---|
| `vaults` | `vault.list`, `vaultId` on requests and results, the three vault error codes |
| `waiting` | `waiting.list`, `waiting: true` on `clip.result` and `feed.result` |
| `feedCount` | `feed.count` |
| `pageMetadata` | Optional `clip.save` fields for article attribution and reading direction |

The extension prefixes its client-less status request id with `meta-`. A supporting host forwards it as `host-meta-`, checks the echoed id, then restores the original id. Only a hub seeing both the host marker and this prefix advertises `pageMetadata`. Older peers keep the previous status and save shapes.

With this feature a save may include `author` (display names separated by commas), `published` (the page’s calendar date, YYYY-MM-DD), `site` (publication name), `lang` (language tag) and `dir` (ltr or rtl). Omit unknown values. Each string has 1 to 200 characters. The app rejects future dates and invalid metadata before filing or queuing.

A vault id is a UUID in lower case with hyphens. It stays the same when the vault is renamed or moved. None of the new messages carries a vault's path.

## 1. `hub.status`: the open vault and the features

Sent by the hub (or the native host on its behalf). Four optional fields, allowed only with `connected: true`:

| Field | Meaning |
|---|---|
| `vaultId` | Id of the vault open in the window |
| `vaultName` | Its display name, 1 to 120 characters |
| `locked` | `true` while the open vault is encrypted and locked |
| `features` | A list without repeats from `vaults`, `waiting`, `feedCount`, `pageMetadata`; at most 16 entries |

`version` and `vaultPath` are still required when connected. With `connected: false` none of the four may be present.

Old peers: an older hub leaves them out. An older extension reads `connected`, `version` and `vaultPath` as before.

## 2. `vault.list` and `vault.list.result`

The extension asks `vault.list` `{requestId}`. The hub answers `vault.list.result` `{requestId, vaults, openVaultId?}`.

Each vault (at most 64, `MAX_VAULTS`) has:

| Field | Meaning |
|---|---|
| `vaultId`, `name` | Id and display name (1 to 120 characters) |
| `open` | `true` for the one vault open in the window |
| `encrypted` | The vault is encrypted |
| `encryption` | Optional coverage. `full` requires `encrypted: true`, `none` requires `encrypted: false`, and `partial` allows either |
| `encryptedPercent` | Optional integer from 0 through 100, only for `partial` |
| `locked` | Encrypted and its key is not in memory. Only an encrypted vault can be locked |
| `available` | `false` when the folder cannot be reached. Requests for it then answer `vault_unavailable` |
| `waiting` | Clips waiting in this vault's inbox, 0 or more |

To request coverage, prefix the `vault.list` request ID with `state-`. A supporting host forwards
`host-state-` with the same suffix and restores the original ID on reply. Only that host marker
allows the hub to send coverage. Older hosts or hubs can return the original list without either
optional field. Keep using `locked` and `open` for save routing regardless of coverage.

`openVaultId` is left out when no vault is open. The hub must make sure that at most one vault is open and that no id appears twice; the schema cannot check this.

Old peers: an older hub answers `invalid_request`.

## 3. Naming the target vault

Sent by the extension: an optional `vaultId` on `clip.save`, `feed.subscribe`, `listFolders`, `listDestinations`, `page.lookup`, `clip.undo`, `operationStatus` and `app.open`. Left out means the open vault, which is what an older extension sends.

Sent by the hub:

| Result | Addition |
|---|---|
| `clip.result`, `feed.result`, `listFolders.result`, `page.lookup.result` | Optional `vaultId`: the vault that answered |
| `clip.result` | Optional `waiting: true`: the clip went into the vault's encrypted inbox ("Saved. You can read it after unlocking."). `filePath` is then the path inside the inbox and `itemId` is the request id |
| `feed.result` | Optional `waiting: true`: the subscription went into the inbox and starts after unlocking. `subscriptionId` is then the request id, and `alreadySubscribed` is left out |
| `page.lookup.result` | Optional `locked: true`: no `clip`, `clipCount` 0, `following` and `categories` empty, no `suggestedCategory` |
| `listFolders.result` | Optional `locked: true`: folder names may be listed, every count is 0 |

`waiting` and `locked` are only ever `true`; they are left out otherwise. `waiting` is allowed only with `ok: true`. A result stored for `operationStatus` carries the same fields.

Old peers: an older hub answers `invalid_request` to a request with `vaultId`.

## 4. Error codes

Sent by the hub in `error` and in a failed result:

| Code | Meaning |
|---|---|
| `vault_locked` | The operation needs an unlocked vault |
| `vault_changed` | The named vault is listed but is not the open one, and the operation works on the open vault only. The hub never falls back to another vault. The extension asks `vault.list` again |
| `vault_unknown` | The vault id is not in the hub's list |

The error object may also carry `vaultId`: the id of the vault the hub has open.

Old peers: an older extension shows the three codes as `internal`.

## 5. `waiting.list` and `waiting.list.result`

The extension asks `waiting.list` `{requestId, vaultId?}`. The hub answers `waiting.list.result` `{requestId, vaultId, waiting, items}`.

`waiting` counts every clip in that vault's inbox. `items` (at most 100, `MAX_WAITING_ITEMS`) are the saves this app made into the inbox, each `{opId, savedAt, state}`:

| `state` | Meaning |
|---|---|
| `waiting` | Still in the inbox |
| `filed` | Filed into the vault after unlocking |
| `unknown_origin` | Found in the inbox with no matching record; kept for the reader to decide |
| `failed` | Could not be filed |

`opId` is the request id of the save. `savedAt` is an ISO date and time with a timezone. There are no titles, addresses or text.

Old peers: an older hub answers `invalid_request`.

## 6. `feed.count` and `feed.count.result`

The extension asks `feed.count` `{requestId, vaultId?}`. The hub answers `feed.count.result` `{requestId, vaultId, locked, feeds?, unread?, failing?, items?}`.

- `locked: false`: `feeds` and `unread` are required; `failing` and `items` are optional.
- `locked: true`: none of `feeds`, `unread`, `failing`, `items` may be present.

`items` (at most 200, `MAX_FEED_ITEMS`) are `{subscriptionId, title, category?, unread, moved?}`. `title` and `category` are 1 to 256 characters. `moved` is `true` when the feed reported a new address. No feed address is sent.

Old peers: an older hub answers `invalid_request`.

## Request by vault state

A request without `vaultId` is for the open vault, so only the first two columns apply to it. To the extension, a listed vault that is not open behaves like a locked one: its database is closed, so the hub can take a save into the inbox and read folder names from disk, and nothing more.

| Request | Open and unlocked | Open and locked | Listed, not open | Unknown id |
|---|---|---|---|---|
| `clip.save` | `clip.result`, filed | `clip.result` with `waiting: true` | `clip.result` with `waiting: true` | `vault_unknown` |
| `feed.subscribe` | `feed.result` | `feed.result` with `waiting: true` | `feed.result` with `waiting: true` | `vault_unknown` |
| `listFolders` | `listFolders.result` with counts | `listFolders.result` with `locked: true`: names, counts 0 | `listFolders.result` with `locked: true`: names, counts 0 | `vault_unknown` |
| `listDestinations` | `listDestinations.result` | `listDestinations.result` (names only) | `listDestinations.result` (names only) | `vault_unknown` |
| `page.lookup` | `page.lookup.result` | `page.lookup.result` with `locked: true` | `vault_changed` | `vault_unknown` |
| `clip.undo` | `clip.undo.result` | Clip still in the inbox: `clip.undo.result`. Clip already filed: `vault_locked` | Clip still in the inbox: `clip.undo.result`. Otherwise `vault_changed` | `vault_unknown` |
| `operationStatus` | `operationStatus.result` | `operationStatus.result`; a stored result may carry `waiting: true` | `operationStatus.result`; a stored result may carry `waiting: true` | `vault_unknown` |
| `app.open` | `app.open.result` | View `clip`: `vault_locked`. Otherwise `app.open.result` (the window shows the lock screen) | `vault_changed` | `vault_unknown` |
| `waiting.list` | `waiting.list.result` | `waiting.list.result` | `waiting.list.result` | `vault_unknown` |
| `feed.count` | `feed.count.result` with numbers | `feed.count.result` with `locked: true` | `feed.count.result` with `locked: true` | `vault_unknown` |
| `vault.list` | `vault.list.result` (names no vault) | same | same | same |

In every column, a vault whose folder cannot be reached (`available: false`) answers `vault_unavailable`, and a hub that does not list the feature answers `invalid_request`.

## Protected folders

A client asks for both metadata and protected folders with a status id starting
with `meta-folders-`. A supporting native host forwards it as `host-folders-meta-`
and restores the original id on return. An older host uses the existing
`host-meta-` prefix and receives only the previous features.

After the hub advertises `protectedFolders`, clients can send
`protectedFolders: true` on `listFolders`, `listDestinations`, `clip.save` and
`operationStatus`. A protected entry is `{path, protected: true}` with no count.
Ordinary destinations remain strings. A waiting success adds `waitingIn: "folder"`
and uses the request id as item id. A folder whose key has not been confirmed
on this computer returns `folder_not_ready`. No response includes a protected
clip title. Without the option, replies retain their previous shapes.

# Plugin deprecation policy

This policy governs how the ClipCatcher plugin platform deprecates API
surfaces that external plugin authors build against: the wasm payload ABI
(`ABI_REVISION`), the host API version (`HOST_API_VERSION`), the manifest
schema (`packages/contracts/schemas/plugin-manifest/v1.json`), event and
command conventions, and the SDK (`@clipperfeed/plugin-sdk`).

## Principles

- **Additive within a major.** Within a major version (for example, host API
  `1.x` / ABI `1.x`), changes are additive only: new optional manifest fields,
  new event types, new host functions, and new capability values may be added
  without deprecating anything. A plugin built against the current major
  keeps working.
- **No silent breaking changes.** A breaking change is announced as a
  deprecation first, never applied without notice.
- **Typed refusal, not a crash.** A plugin on a deprecated or incompatible
  surface is refused with a typed error (`IncompatibleApiRange`,
  `AbiMismatch`, `MissingExport`, `CapabilityDrift`) — never a hub crash.

## What can be deprecated

| Surface | Example | How it is deprecated |
| --- | --- | --- |
| Host API version (`HOST_API_VERSION`) | Host API `1.0.0` -> `2.0.0` | A new major requires a new `apiRange` on the manifest; the old major keeps loading until its end-of-support date. |
| ABI revision (`ABI_REVISION`) | ABI `1.0.0` -> `2.0.0` | A new revision changes guest exports/imports or the `init` handshake. The old revision keeps instantiating until its end-of-support date. |
| Manifest schema (v1) | A capability value is removed | The value is marked deprecated; the validator accepts it during the notice period and refuses it afterwards. New values are added first. |
| Event / command convention | An `on_<event>` export renamed | The old export is accepted alongside the new one during the notice period. |
| Host function | A host function is removed | It returns a typed error (`InvalidTarget`) during the notice period, then is removed. |
| SDK API | A type or harness function is removed | Marked `@deprecated` in the `.d.ts` for at least one minor release before removal. |

## Notice and timeline

1. **Announcement.** A deprecation is announced in the release notes and in
   the relevant contract document (the contract gains a "Deprecated" note
   naming the replacement and the removal target).
2. **Notice period.** Deprecated surfaces keep working for **at least two
   minor releases** of the hub, or **at least 90 days**, whichever is longer,
   after the announcement. During the notice period the hub may emit a
   deprecation log line but does not refuse the plugin.
3. **Removal.** After the notice period, the surface is removed in a new
   **major** release. Plugins using a removed surface are refused with a
   typed error naming the replacement (see Principles above).
4. **Support window.** The current host API major and ABI revision are
   supported until the next major ships. A major is supported for at least
   **two minor releases** after the next major is released.

## What is NOT deprecated by this policy

- **Plugin data and state.** Removing a plugin or a capability does not
  delete a plugin's namespaced state unless the user uninstalls it.
- **Local installs.** Local-folder installs keep working offline even when
  the catalog's trust state changes; they surface the trust state instead of
  blocking.

## Questions

If you build a plugin and a surface you depend on is deprecated, the
replacement is named in the contract note and in the release notes. If the
replacement is unclear, file an issue against the plugin platform before the
removal date — a deprecation without a usable replacement is a policy
failure, not a plugin bug.

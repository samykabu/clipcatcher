# Mounting plugins

Import from "../plugins/places" in a view. Mount only for the current open vault, keyed by session generation. The hook listens for plugin and session changes. No hub calls per row.

```tsx
const {places,run,dialogs,editor} = usePluginRunner(vaultId)
const input = {kind:"clip", id} as const
// Render {dialogs} once and spread {...editor} on NoteEditor.
<PluginToolbar items={places?.clipToolbar} input={input} run={run} />
<PluginPanels vaultId={vaultId} items={places?.sidebarPanel} input={input} run={run} />
openMenu(button, [...ownItems, ...pluginMenu(places?.folderMenu, {kind:"folder", path}, run)])
```

Use pluginMenu with clipToolbar for a clip menu or export for {kind:"clips", ids} (also a single id). For the shell palette mount <PluginPalette items={places?.commandPalette} input={input} run={run}/> only in the active page. A custom palette can map title, keywords and run(c,input) when the input kind matches. Route edits through the editor. PluginStatus takes name and stop for an active run. The contract has no status contribution place. Mount a panel preview only when visible. The hub supplies the cleaned fragments, never pass arbitrary content to Frame.

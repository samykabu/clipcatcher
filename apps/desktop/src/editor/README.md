# The note editor

A self-contained React component for editing a clip or a note: visual editing and Markdown source of the same text.
Built on CodeMirror 6 (`@codemirror/state` 6.7.6, `view` 6.44.5, `commands` 6.11.2, `search` 6.7.3, all MIT), with the app's own parser (`views/markdownSource.ts`) deciding what each piece of text is.

**Text and Markdown in, text and Markdown out.** The editor never calls the backend. Everything it needs from the app comes through props.

```tsx
import { NoteEditor } from "../editor";
import type { NoteEditorHandle } from "../editor";

const editor = useRef<NoteEditorHandle>(null);
<NoteEditor ref={editor} value={fileText} onDirtyChange={setDirty} onSave={save}
  header={<><Title /><Properties /></>} actions={<><CancelButton /><SaveButton /></>}
  pictures={pictureService} findClips={findClips} openLink={openLink}
  commands={pluginCommands} codeBlockPreviews={previews} />
// when saving: only the text that was sent counts as saved; the person may type on while it is written
const sent = editor.current.getValue();
await writeFile(sent);
editor.current.markSaved(sent);
```

Try it alone: `npm run dev` in `apps/desktop`, then open `http://localhost:1420/test-pages/editor.html`
(`?theme=dark`, `?note=arabic|long|crlf|empty`, `?mode=source`, `?plain` for no callbacks).

## What goes in and comes out
- `value` is the file as stored: the properties between the two `---` lines, then Markdown. Any line endings, with or without a byte order mark.
- `getValue()` gives the text to save. **Without an edit it is `value`, byte for byte.** After an edit only the edited bytes differ: every other line keeps its own ending, and new lines end like the lines beside them.
- A new `value` replaces the text and its undo history. Do not feed the editor's own text back as `value` on every key.
- `markSaved(sent)` after a successful save, with the text that was sent: what was typed since stays unsaved. `onDirtyChange` says when there is something to save. `onDocChange` fires on every change; read the text only when you need it.

## Props
| Prop | Meaning |
|---|---|
| `value` | The file's text. |
| `defaultMode`, `onModeChange` | `"visual"` (default) or `"source"`. Switching keeps text, cursor and undo. |
| `onDirtyChange`, `onDocChange`, `onSave` | `onSave` is Ctrl+S. |
| `readOnly` | No editing. |
| `showProperties` | Off (default): Visual hides the properties block and nothing done there can change it; the app draws its own properties in `header`. On: it is shown as text. Markdown source always shows it. |
| `header` | Drawn above the text and scrolling with it, in Visual: title and properties. |
| `actions`, `status` | The end of the first bar (Save, Cancel), and words in place of "No changes yet" / "Edited, not saved". |
| `pictures` | The app's picture service, see below. |
| `findClips(query, signal)` | Gives the link window its "Another clip" side. Each choice has a `title`, a `detail` line and the `target` to write, a path relative to this note as the reading view understands it. |
| `openLink(target)` | Ctrl+click on a link. |
| `commands`, `pinnedPlugins`, `onPinnedPluginsChange`, `onManagePlugins` | Plugin commands, see below. Without `pinnedPlugins` the editor keeps the pins itself, until it closes. |
| `codeBlockPreviews` | Plugin drawings under code blocks, see below. |

A tool that needs a callback the app did not give is not shown (for example "Link to a clip" without `findClips`).

### Handle
`getValue()`, `isDirty()`, `markSaved(sent?)`, `getMode()`, `setMode(mode)`, `focus()`, `find()`, `run(id)`.
`run` takes a tool id (`para h1 h2 h3 h4 bold italic strike highlight code link clip picture ul ol task quote callout codeblock table hr undo redo find`) or a plugin command's id.

## Pictures
```ts
pictures: {
  resolve(target): string | null,              // the address the app serves this picture from
  pick?(): Promise<{ target, alt? } | null>,   // let the owner choose one; the app stores it
  store?(file: File): Promise<{ target, alt? } | null>, // a pasted or dropped picture
}
```
The editor writes `![alt](target)` and draws `resolve(target)`. A picture with no address shows as a labelled chip. Without `pick` the Picture window asks for an address only; without `store` pasted pictures are ignored.

## Plugin commands
The app turns each allowed plugin command into a `PluginCommand` and runs the plugin inside `run`. The following example adds a diagram command to the toolbar and slash menu.

```ts
{ id: "diagrams.make", plugin: { id: "diagrams", name: "Diagrams" }, label: "Diagram", icon: "diagram",
  keywords: "boxes arrows", places: ["toolbar", "slash"], input: "selection",
  run({ input, text, block, direction, signal }) => Promise<CommandResult> }
```
- `input`: `"selection"` (the selected text, may be empty), `"block"` (the block the cursor is in) or `"document"` (the text below the properties). The plugin gets that text, the kind of block and the direction. Nothing else: no editor object, no position, no other text.
- The result is exactly one of `{ edit: { replace } }`, `{ edit: { insertAfter } }`, `{ nothing: "words" }`, `{ error: "words" }`. Anything else is refused.
- `replace` replaces the given text. `insertAfter` adds a block of its own after the block the text is in.
- The edit is **one undo step**; one Ctrl+Z brings back the text and the selection.
- The editor remembers the range and its exact text and moves it along with edits made elsewhere. If the text itself changed meanwhile, nothing is applied: "The text changed while Diagrams was working", with Run again and Copy the result.
- Limits (`pluginCommandLimits`): 256 kB in, 1 MB out, 5 seconds, one command at a time, Cancel offered after half a second. Over a limit: a plain message, no partial edit.
- Commands with `places: ["toolbar"]` sit in the Plugins menu, and on the toolbar itself for pinned plugins. `["slash"]` puts them in the slash menu under the plugin's name.
- `icon` is one of `iconNames`; anything else shows a puzzle piece.

The app still owns permissions (asking before the first run, per vault), locking, and closing: when the editor goes away the `signal` is aborted and nothing is applied.

## Code block previews
```ts
{ language: "diagram", plugin: { id: "diagrams", name: "Diagrams" },
  mount(element, code, { theme }) => { update(code), destroy() } }
```
Under a top-level code block of that language the editor draws a bordered frame with the line "Drawn by Diagrams" and calls `mount` with an empty element inside it. The app fills the element, with its cleaned, script-free frame (A6). `update` is called at most every 300 ms while the code is typed. The editor never puts plugin output into the page itself.

## What Visual does with Markdown
The Markdown stays the document. Visual hides marks and draws in place: headings, bold, italic, strikethrough, `==highlight==`, inline code, links, `[[note]]` links, pictures, bullet / numbered / task lists, quotes, callouts (`> [!note] Title`), fenced code blocks with a language list and Copy, tables as real cells, dividers. Anything else (HTML, footnotes, link references, maths, uneven tables, tables inside lists or quotes) is shown as its source in a monospace face and can be edited as text.

Keys: Ctrl+B / I / E, Ctrl+Shift+X (strike), Ctrl+Shift+H (highlight), Ctrl+K (link), Ctrl+Alt+0..4 (paragraph, headings), Ctrl+Enter (tick a task), Ctrl+F, Ctrl+Z / Y, Ctrl+S, `/` for the insert menu, Tab and Shift+Tab to nest list items. In a table: Tab, Enter, arrows, Alt+Shift+arrows for rows and columns, Shift+F10 for the table tools, Esc to leave.

## Files
| File | Holds |
|---|---|
| `NoteEditor.tsx`, `LinkWindow.tsx`, `popups.tsx`, `icons.tsx`, `editor.css` | The component, its windows and its look. |
| `core.ts` | CodeMirror set up without React: modes, keys, text in and out. |
| `lineEndings.ts` | Line endings and byte order mark kept beside the text. |
| `blocks.ts`, `state.ts` | The note as parsed blocks; only the blocks around an edit are parsed again. |
| `decorate.ts`, `widgets.ts`, `table.ts` | What Visual draws. |
| `commands.ts`, `plugins.ts` | Every edit as a change to the Markdown; running plugin commands. |
| `types.ts` | The interface to the app. |

Tests: `npm test` (parser, line endings, block parsing) and `npm run test:editor` (headless Edge with real keys: `test-browser/`).

Colours follow the design's tokens with the editor's own copies, so it looks right wherever it is placed. Set `--cfe-bg`, `--cfe-text`, `--cfe-accent` and so on (see the top of `editor.css`) to override one.

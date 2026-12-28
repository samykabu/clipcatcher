# The reader part (`views/feeds`, `views/search`)

Feeds in five layouts, the article page, manage feeds, search, the command palette and the quick switcher. Everything is built on the typed client (`src/api`) and the frame (`src/shell`, `src/ui`).

## Use it

```ts
import { registerReader } from "./views/feeds/index";
import { registerSearch } from "./views/search/index";
registerReader();   // pages, the Feeds section of the Library panel, status lines, commands
registerSearch();   // Search page, the Search and Read later panels, palette, quick switcher
```

Call both once before `<Shell>` is drawn. They need nothing else: the session and the open vault come from `session_get` and `session-changed`.

| Page id | Parameters | What |
|---|---|---|
| `feeds.articles` | `{ scope: ArticleScope, status: ReadStatus \| null, q: string }` | The list. One tab per scope |
| `feeds.article` | `{ id }` | One article, as a side page or a tab |
| `feeds.manage` | `{ tab: "feeds" \| "categories" \| "opml" }` | Manage feeds |
| `search.all` | `{ q, scope: "everything" \| "clips" \| "articles" }` | Search |

From other parts: `openScope({ kind: "feed", id })`, `openAddFeed(url?)`, `openManage(tab)` (from `views/feeds/index`), `openSearch(text?)` and `openPalette("cmd" | "go")` (from `views/search/index`).

The reader opens pages of other parts by id and checks first that they exist: `clips.clip { id }`, `clips.library { folder }` or `{ view }`, `clips.note { id }`, `canvas.canvas { id }`.

## How it is put together

- `data.ts`: the session, and the feeds, categories, counts, folders and settings of the open vault in one small store. Everything is dropped when the vault locks or another opens (`onReset`). `onChange` passes on `vault-data-changed`.
- `lists.ts`: the list of articles. It pages through the hub (group after group when the list is grouped, so rows on screen never move), refreshes without losing the place, and keeps an article that was just opened where it is under "Unread". Lists are kept while their tab is behind.
- `actions.tsx`: every action on an article or a feed, used alike by buttons, menus and keys. Each changes the screen at once and puts it back if the hub refuses.
- `parts.tsx`: `Windowed` draws a long list block by block (only blocks near the screen are in the page; the others are space of the height they had). Use it inside an `InfiniteList` for anything that can hold thousands of rows.
- `clean.ts`: a second fence around article HTML: only reading markup, no scripts, no network pictures, links open in the browser through the hub.
- `overlays.tsx`: "Follow a feed" and the palette live in one small root of their own, so they open from anywhere.
- `markdown.ts`: an article as Markdown ("Copy as Markdown") and as a page for the printer ("Print"). "Save as PDF" clips the article and hands the clip to Clip to PDF through `setPdfPath`, which `registerSearch()` fills from the plugin runner it keeps mounted.
- `views/search/model.ts`: search words, palette ranking, and loading saved searches from the vault (`searches_list`, `search_save`, `search_delete`), with the one-time move out of the layout store.

## Develop and test

```
npx vite --mode mock --port 1447        # then http://localhost:1447/test-pages/reader.html
node --experimental-strip-types --test test/reader-lists.test.mjs test/reader-search.test.mjs
node --test test/reader-ui.test.mjs     # headless Edge, starts its own server; four scenarios at a time, about a minute
node test-pages/reader-look.mjs         # pictures of every screen into test/shots
```

Address switches of the dev page: `?open=articles|later|starred|manage|search`, `?theme=dark`, `?mock=locked,offline,slow,errors`, `?big=5000` (thousands of made-up articles and results, long Arabic titles among them).

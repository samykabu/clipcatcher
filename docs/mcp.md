# Use ClipCatcher with AI agents

ClipCatcher can let AI tools on your computer search your clips, save new ones, keep notes for later, and read and organise your feeds. The app itself is the server (it speaks MCP, the Model Context Protocol), so it must be running while an agent uses it.

Agent access is off until you turn it on.

## Turn it on

1. Open Settings and go to **AI agents**.
2. Turn the switch on.
3. Choose **New key**, give it a name, and choose what it may do and which folders it reaches.
4. Copy the key. ClipCatcher shows it only once.
5. Under **Connect a client**, open your client and follow the steps.

If you leave the switch on, access starts again with the app. When you turn it off, the port closes and every connection ends at once.

The address is `http://127.0.0.1:43117/mcp` unless you change the port. If another program already uses the port, Settings tells you. Choose another port there, then give your clients the new address.

## Keys

Make one key for each client, so you can remove one without touching the others. A key says three things: what the client may do, in which vaults, and in which folders.

**What it may do.** Tick any of these.

| Permission | Tools it gives |
| --- | --- |
| Read clips | `list_clip_folders`, `list_clips`, `read_clip`, `read_memory` |
| Search | `search_clips`, `search_memory` |
| Save clips | `save_clip`, `save_article_as_clip`, `create_clip_folder`, `move_clips`, `remember`, `update_memory`, `forget_memory` |
| Manage feeds | All eleven feed tools, reading included |

**In which vaults.** An agent only ever reaches the vault that is open and unlocked. A key works there only if that vault is ticked on the key.

**In which folders.** For each vault of the key you choose one of two:

- **All folders**: every folder under Clips, and clips that lie in no folder. Protected folders are left out.
- **Only these folders**: the folders you tick, and the folders inside them. Nothing else: not the clips that lie in no folder, and not a new folder at the top of Clips.

**Memory** is its own tick, in both cases. With it, the key gets the five memory tools and sees `clips/Memory`. Without it, those tools do not exist for the key. Every key with Memory shares the same notes, so a key that reaches few folders can read what a key that reaches many wrote there.

Feeds and their articles lie in no folder. **Manage feeds** decides about them, whatever folders the key has.

### What lies outside does not exist for the agent

For everything outside the folders of its key, the agent gets no titles, no search results, no counts and no folder names. An id of a clip outside gets the same answer as an id that nobody has, and a folder outside gets the same answer as a folder that does not exist. The agent cannot save, move or create anything outside, and cannot move a clip out of or into a place it does not reach. `list_categories` counts only the clips the key reaches, and leaves out a category that only clips outside use.

A change to a key counts from the agent's next request. Nothing has to reconnect.

### A folder is the folder you chose, not its name

- Rename or move a folder in ClipCatcher, and the keys that name it keep it.
- Delete a folder, and it leaves every key. A new folder with the same name is a new folder: no key reaches it until you tick it.
- Rename or move a folder outside ClipCatcher, for example in File Explorer, and it drops out of the key. Tick it again in Settings. This also happens to every chosen folder when the whole vault is copied to another disk or restored from a backup.
- A key with **Only these folders** and no folder left reaches nothing. It never falls back to everything.
- A normal folder moved into a chosen folder comes within the key's reach. Protected folders have their own rule.

Keys from before this choice existed have **All folders** and Memory, which is what they had.

### Protected folders

Suppose you protect **Work/Private**. A key with **All folders** or **Work** alone cannot reach it, even when you open it. If the key already had access to Private before you protected it, that access ends.

To share it, edit the key in **Settings → AI agents**, choose **Only these folders**, tick **Work/Private** itself and save. Unlock Private in ClipCatcher. The key's usual permissions now apply inside Private and its subfolders.

**Lock Private to stop access.** Settings still shows your choice. The agent gets the same answer as for a missing folder, even with a saved clip ID. It cannot queue a save there like the browser extension can. No agent tool can unlock the folder. Never give an agent your password or recovery key.

Unlocking Private restores access. To stop it permanently, remove Private from the key or revoke the key. Neither locking nor revoking takes back anything the client already read, sent to an AI service or copied into shared Memory.

### Other things to know

You can have up to 50 keys. Settings shows when each key was last used. **Revoke** stops a key at once. If you lose a key, revoke it and create a new one. ClipCatcher keeps only a fingerprint of each key and cannot show it again.

## Connect a client

The setup text for each client is in Settings, with your address already filled in. Each one has a **Copy** button.

- **Visual Studio Code** and **VS Code Insiders**: choose the **Add to** button, then **Install** in the editor. It asks for your key in a password box. The link never contains the key.
- **Cursor**, **Claude Code** and **Codex**: copy the text and put your key in place of `YOUR_KEY`.
- **Claude Desktop**: this needs Node.js, because it connects through a helper called `mcp-remote`.
- **Another client**: choose "Streamable HTTP", use the address from Settings, and send the header `Authorization: Bearer YOUR_KEY`.

Use the connection settings generated by ClipCatcher. Give each client its own key.

Except in VS Code, the key is saved as plain text in the client's settings file. Do not share that file or put it in a code repository.

## What agents can do

There are 24 tools. A key sees only the tools its permissions give it, and the memory tools only with Memory.

**Clips**: `list_clip_folders`, `list_clips`, `search_clips`, `read_clip`, `save_clip`, `save_article_as_clip`, `create_clip_folder`, `move_clips`

`save_clip` takes text, or only a web address. With only an address, ClipCatcher opens the page and saves its main text.

**Memory**: `search_memory`, `read_memory`, `remember`, `update_memory`, `forget_memory`

Memories are ordinary Markdown notes in `clips/Memory` in your vault. You can read and edit them like any other note. The clip tools cannot save or move clips into that folder.

**Feeds**: `list_feeds`, `list_categories`, `list_articles`, `read_article`, `discover_feeds`, `add_feed`, `rename_feed`, `move_feed`, `set_feed_paused`, `refresh_feed`, `mark_articles`

Listing or reading an article does not mark it as read. Only `mark_articles` does that.

### How the folders of a key limit each tool

| Tool | With a key that does not reach everything |
| --- | --- |
| `list_clip_folders` | Lists only reached folders. Counts and the total count only reached clips |
| `list_clips` | Only reached clips. The total and the paging count only those. A folder outside gives an empty list, like a folder that does not exist |
| `search_clips` | Searches only reached clips, so a word, tag, address or folder name that exists only outside finds nothing |
| `read_clip` | An id outside is answered like an id nobody has. The file is not opened |
| `save_clip` | Saves only into a reached folder, or a new folder inside one. Without a folder it saves at the top of Clips, which only **All folders** reaches |
| `save_article_as_clip` | The same rule for the folder. The article itself comes from a feed and lies in no folder |
| `create_clip_folder` | Only inside a reached folder. With **Only these folders**, never at the top of Clips |
| `move_clips` | Every clip must be reached and the target must be reached, or nothing moves. A clip that shows a picture from a folder outside is not moved, because a move copies its pictures along |
| `search_memory`, `read_memory`, `remember`, `update_memory`, `forget_memory` | Exist only for a key with Memory, and work only in `clips/Memory` |
| `list_categories` | Feed counts as they are. Clip counts only for reached clips. A category that only clips outside use is not listed |
| `list_feeds`, `list_articles`, `read_article`, `mark_articles`, `discover_feeds`, `add_feed`, `rename_feed`, `move_feed`, `set_feed_paused`, `refresh_feed` | Not limited by folders. They need **Manage feeds** |

No tool returns pictures, and no tool undoes anything. What an agent saved or moved, you can undo only by hand in the app.

Long results come in parts: a list returns up to 50 items at a time, and a text up to 50,000 characters. The agent can ask for the next part.

You can ask, for example:

- "What is unread in my Rust category? Save the two most useful articles."
- "Find what I clipped about SQLite and summarise it."
- "Remember that I prefer short answers."

## What agents cannot do

- Delete your clips or unsubscribe you from a feed. You do that in the app.
- Change or forget anything outside `clips/Memory`, apart from moving clips between folders. A forgotten memory stays in the app's `deleted-clips` folder for 30 days. To get it back, open Settings, find **Deleted clips** and choose **Open folder**.
- See notes in your vault that are outside the `clips` folder.
- Open addresses on your own computer or home network. Only public web pages work.
- Connect from another computer, or from a web page in your browser.
- See the private parts of your feed addresses, such as tokens.

An agent whose key has **Save clips** and Memory can change or forget any note in `clips/Memory`, including notes you put there yourself.

## Before you give out a key

- What an agent reads is sent to the AI service behind it. Give keys only to tools you trust.
- Articles and web pages can contain text written to mislead an agent. ClipCatcher labels such text as source content, but an agent may still be fooled. Leave out **Save clips** and **Manage feeds** when the agent does not need to change anything, and give it only the folders it needs.
- A key that may save can still learn a little about what it does not reach. If saving into a folder name is refused where a new name would have been accepted, something by that name is there. Text inside a clip it does reach can name other notes. And every key with Memory reads what the others wrote there.

## If it does not work

| What you see | What to do |
| --- | --- |
| The client cannot connect | Check that ClipCatcher is running, the switch is on, and the address matches Settings |
| 401 | The key is wrong or revoked. Create a new one |
| 403 | The client uses another host name or runs in a browser. Use the exact address from Settings |
| 429 | Too many requests at once. A key can send 120 in a burst, then 4 per second. Wait a few seconds |
| A tool is missing | The key lacks the permission for it, or lacks Memory for the memory tools. Edit the key in Settings |
| `folder_unavailable` | The key does not reach that folder, or it does not exist. The agent can call `list_clip_folders` to see what it has |
| `clip_unavailable` | The key does not reach that clip, or it does not exist |

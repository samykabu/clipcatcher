// Clips: lists, one clip, saving, moving, deleting, and the links between clips.
import type { ClipCounts, PropertyChange } from "../../api/contract/clips";
import { makeClip, picture } from "../data/make.ts";
import type { SomeHandlers } from "../engine/ctx";
import { pageOf } from "../engine/paging.ts";
import {
  webPictures, clipCard, clipDocument, clipGroups, clipLinks, clipRevision, filterClips, linkRef, linkTitles, relPath, storedPath, sortClips,
} from "../engine/query.ts";
import { isSealed, needUnlocked } from "../engine/protect.ts";
import type { ClipRec, VaultData, VaultRec, World } from "../engine/types";
import { countWords, fail, hostOf, isText, sameRevision, wordsOf } from "../engine/util.ts";
import { changed, keepUndo, nowS, open, remember, summaryOf, takeUndo, touchFolder } from "../engine/world.ts";

const accepted = new WeakMap<ClipRec, string>();

function clipOf(d: VaultData, id: unknown): ClipRec {
  return d.clips.find((c) => c.id === id) ?? fail("not_found", "That clip is gone.");
}

function doc(w: World, v: VaultRec, d: VaultData, c: ClipRec) {
  return clipDocument(v, d, c, summaryOf(w, v).readOnly);
}

function checkTitle(title: unknown): string {
  if (!isText(title)) return fail("invalid_input", "Give the clip a title.", { kind: "field", field: "title" });
  if (title.trim().length > 180) fail("name_too_long", "The title is too long for a file name.");
  return title.trim();
}

function folderOf(d: VaultData, folder: string | undefined): string {
  const f = folder ?? d.defaultFolder;
  // A locked protected folder takes no clip, and nothing is said about the folders below it.
  needUnlocked(d, f);
  if (f !== "" && !d.folders.includes(f)) fail("not_found", "That folder does not exist.");
  return f;
}

/** Applies changed properties. Says which lists the change touches. */
function applyProperties(d: VaultData, c: ClipRec, p: PropertyChange | undefined, now: number): { tags: boolean; category: boolean } {
  const touched = { tags: false, category: false };
  if (!p) return touched;
  if (p.source !== undefined) c.source = p.source;
  if (p.author !== undefined) c.author = p.author;
  if (p.published !== undefined) c.published = p.published;
  if (p.saved !== undefined) {
    const at = p.saved === null ? NaN : Date.parse(p.saved);
    if (p.saved !== null && Number.isNaN(at)) fail("invalid_input", "That is not a date.", { kind: "field", field: "saved" });
    c.savedAt = p.saved === null ? null : Math.floor(at / 1000);
  }
  if (p.categoryId !== undefined) {
    if (p.categoryId !== null && !d.categories.some((x) => x.id === p.categoryId)) fail("not_found", "That category is gone.");
    c.categoryId = p.categoryId;
    c.suggestedCategoryId = null;
    touched.category = true;
  }
  if (p.tags !== undefined) {
    c.tags = [...new Set(p.tags.map((t) => String(t).trim().toLowerCase()).filter(Boolean))];
    touched.tags = true;
  }
  void now;
  return touched;
}

export const clips = {
  clips_page(input, w) {
    const { v, d } = open(w);
    const q = input.query ?? {};
    const now = nowS(w);
    const any = filterClips(d, q, now, true);
    const counts: ClipCounts = { unread: any.filter((c) => !c.read).length, read: any.filter((c) => c.read).length, all: any.length };
    const wanted = !q.status || q.status === "all" ? any : any.filter((c) => c.read === (q.status === "read"));
    const sorted = sortClips(wanted, q.sort);
    const start = input.anchorId ? Math.max(0, sorted.findIndex(c => c.id === input.anchorId)) : 0;
    const page = pageOf(sorted, input, ["clips", input.vaultId, q], 30, start);
    return { ...page, items: page.items.map(c => clipCard(v, c)), counts };
  },
  clips_groups(input, w) {
    const { d } = open(w);
    const now = nowS(w);
    return clipGroups(d, filterClips(d, input.query ?? {}, now), input.by, now);
  },
  clip_get(input, w) {
    const { v, d } = open(w);
    const c = clipOf(d, input.id);
    const answer = doc(w, v, d, c);
    remember(d, "clip", c.id);
    if (input.markRead && !c.read) {
      c.read = true;
      answer.read = true;
      changed(w, ["clips", "folders", "home"], { clipIds: [c.id] });
    }
    return answer;
  },
  clip_save(input, w) {
    const { v, d } = open(w);
    const c = clipOf(d, input.id);
    if (c.origin !== "app") fail("vault_read_only", "This note was not made by ClipCatcher and cannot be changed here.");
    if (!sameRevision(clipRevision(c), input.expectedRevision)) {
      fail("conflict", "This clip changed somewhere else. Nothing was saved.", { kind: "conflict", revision: clipRevision(c) });
    }
    const title = input.properties?.title !== undefined ? checkTitle(input.properties.title) : c.title;
    const touched = applyProperties(d, c, input.properties, nowS(w));
    let relinked = 0;
    const changedIds = [c.id];
    if (title !== c.title) {
      const old = `[[${c.title}]]`;
      for (const other of d.clips) {
        if (other.id === c.id || !other.markdown.includes(old)) continue;
        other.markdown = other.markdown.split(old).join(`[[${title}]]`);
        other.version += 1;
        other.modifiedMs = w.clock.now();
        relinked += 1;
        changedIds.push(other.id);
      }
      c.title = title;
    }
    if (input.markdown !== undefined) {
      c.markdown = String(input.markdown);
      c.words = countWords(c.markdown);
      c.minutes = Math.max(1, Math.round(c.words / 220));
    }
    c.version += 1;
    c.modifiedMs = Math.max(w.clock.now(), c.modifiedMs + 1);
    // Only the draft this save came from is done with.
    if (c.draft && c.draft.id === input.draft) c.draft = null;
    void v;
    changed(w, ["clips", ...(touched.tags ? ["tags" as const] : []), ...(touched.category ? ["categories" as const, "folders" as const] : []), "home"], { clipIds: changedIds });
    return { revision: clipRevision(c), relativePath: storedPath(v, c), relinked };
  },
  // "Get pictures". Here a site whose name ends in ".invalid" cannot be reached, and one run takes 40 pictures.
  clip_pictures_get(input, w) {
    const { d } = open(w);
    const c = clipOf(d, input.id);
    if (c.origin !== "app") fail("vault_read_only", "This note was not made by ClipCatcher and cannot be changed here.");
    if (!w.app.pictures) fail("unsupported", "Pictures from the web are switched off in Settings.");
    if (!sameRevision(clipRevision(c), input.expectedRevision)) {
      fail("conflict", "This clip changed somewhere else. Nothing was changed.", { kind: "conflict", revision: clipRevision(c) });
    }
    const onWeb = webPictures(c.markdown);
    const asked = [...new Set(onWeb.map((picture) => picture.address).reverse())];
    const names = new Map<string, string>();
    let failed = 0;
    for (const address of asked.slice(0, 40)) {
      if (/^https?:\/\/[^/]*\.invalid(?:[:/]|$)/i.test(address)) { failed += 1; continue; }
      let n = c.attachments.length + 1, name = "";
      do name = `picture-${String(n++).padStart(2, "0")}.png`; while (c.attachments.some((a) => a.target === name));
      c.attachments.push({ target: name, url: picture(`${c.id}/${address}`), sizeBytes: 48_000 });
      names.set(address, name);
    }
    if (names.size) {
      for (const { address, put } of onWeb) if (names.has(address)) c.markdown = put(c.markdown, names.get(address)!);
      c.version += 1;
      c.modifiedMs = Math.max(w.clock.now(), c.modifiedMs + 1);
      changed(w, ["clips", "home"], { clipIds: [c.id] });
    }
    return { kept: names.size, failed, left: Math.max(0, asked.length - 40), revision: clipRevision(c) };
  },
  clip_create(input, w) {
    const { v, d } = open(w);
    const title = checkTitle(input.title);
    const folder = folderOf(d, input.folder);
    const c = makeClip({
      vault: `${v.id}/${w.seq += 1}`, title, folder, markdown: String(input.markdown ?? ""), savedAt: nowS(w), own: true,
      read: true, picture: false,
    });
    c.words = countWords(c.markdown);
    c.minutes = Math.max(1, Math.round(c.words / 220));
    c.modifiedMs = w.clock.now();
    applyProperties(d, c, input.properties, nowS(w));
    d.clips.push(c);
    touchFolder(d, folder);
    changed(w, ["clips", "folders", "tags", "home"], { clipIds: [c.id], folder });
    return doc(w, v, d, c);
  },
  clip_from_address(input, w) {
    const { v, d } = open(w);
    const site = hostOf(String(input.url)) ?? fail("invalid_input", "That is not a web address.", { kind: "field", field: "url" });
    const folder = folderOf(d, input.folder);
    const c = makeClip({
      vault: `${v.id}/${w.seq += 1}`, title: `Page from ${site}`, folder, site, savedAt: nowS(w), read: false,
      markdown: `Clipped from ${site}.\n\nThis is the readable text of the page, as the app would save it.\n`,
    });
    c.source = String(input.url);
    c.modifiedMs = w.clock.now();
    d.clips.push(c);
    touchFolder(d, folder);
    changed(w, ["clips", "folders", "home"], { clipIds: [c.id], folder });
    return doc(w, v, d, c);
  },
  clips_mark(input, w) {
    const { d } = open(w);
    const ids = new Set(input.ids ?? []);
    const hit = d.clips.filter((c) => ids.has(c.id) && c.read !== input.read);
    for (const c of hit) {
      c.read = input.read;
      if (input.read) c.progress = Math.max(c.progress, 100);
    }
    if (hit.length) changed(w, ["clips", "folders", "home"], { clipIds: hit.map((c) => c.id) });
    return { changed: hit.map((c) => c.id) };
  },
  clips_move_to(input, w) {
    const { d } = open(w);
    const folder = folderOf(d, input.folder);
    const before = new Map<ClipRec, string>();
    const moved: string[] = [];
    const failed: { id: string; code: string }[] = [];
    for (const id of input.ids ?? []) {
      const c = d.clips.find((x) => x.id === id);
      if (!c) failed.push({ id, code: "not_found" });
      else if (c.origin !== "app") failed.push({ id, code: "vault_read_only" });
      else if (isSealed(d, c.folder) && !isSealed(d, folder) && input.confirmedFrom?.[id] !== c.folder) {
        failed.push({ id, code: "storage_failure" });
      } else {
        if (c.folder !== folder) {
          before.set(c, c.folder);
          c.folder = folder;
          c.version += 1;
          c.modifiedMs = Math.max(w.clock.now(), c.modifiedMs + 1);
        }
        moved.push(id);
      }
    }
    if (moved.length) {
      touchFolder(d, folder);
      changed(w, ["clips", "folders"], { clipIds: moved, folder });
    }
    const undo = before.size ? keepUndo(w, "clips", input.vaultId, () => {
      if ([...before.keys()].some(c => !d.clips.includes(c) || c.folder !== folder)) fail("conflict", "The clip moved again.");
      for (const [clip, old] of before) {
        clip.folder = old;
        clip.version++;
      }
      changed(w, ["clips", "folders"]);
      return before.size;
    }) : null;
    return { moved, failed, undo };
  },
  clips_remove(input, w) {
    const { d } = open(w);
    const ids = [...new Set(input.ids ?? [])];
    const gone: { clip: ClipRec; at: number }[] = [];
    const failed: { id: string; code: string }[] = [];
    for (const id of ids) {
      const at = d.clips.findIndex((c) => c.id === id);
      if (at === -1) failed.push({ id, code: "not_found" });
      else gone.push({ clip: d.clips[at] as ClipRec, at });
    }
    if (!gone.length) return { deleted: 0, failed, undo: null };
    const dead = new Set(gone.map((g) => g.clip.id));
    d.clips = d.clips.filter((c) => !dead.has(c.id));
    d.recent = d.recent.filter((r) => !(r.kind === "clip" && dead.has(r.id)));
    changed(w, ["clips", "folders", "tags", "home"], { clipIds: [...dead] });
    const undo = keepUndo(w, "clips", input.vaultId, () => {
      for (const g of [...gone].sort((a, b) => a.at - b.at)) d.clips.splice(Math.min(g.at, d.clips.length), 0, g.clip);
      changed(w, ["clips", "folders", "tags", "home"], { clipIds: [...dead] });
      return gone.length;
    });
    return { deleted: gone.length, failed, undo };
  },
  clips_remove_undo: (input, w) => ({ restored: takeUndo<number>(w, input.token, "clips", input.vaultId) }),
  clips_set_category(input, w) {
    const { d } = open(w);
    if (input.categoryId !== null && !d.categories.some((c) => c.id === input.categoryId)) fail("not_found", "That category is gone.");
    const ids = new Set(input.ids ?? []);
    const hit = d.clips.filter((c) => ids.has(c.id));
    for (const c of hit) {
      const restore = !input.categoryId && accepted.get(c) === c.categoryId;
      if (input.categoryId && input.categoryId === c.suggestedCategoryId) accepted.set(c, input.categoryId);
      else accepted.delete(c);
      c.suggestedCategoryId = restore ? c.categoryId : null;
      c.categoryId = input.categoryId;
    }
    if (hit.length) changed(w, ["clips", "categories", "folders", "home"], { clipIds: hit.map((c) => c.id) });
    return { changed: hit.map((c) => c.id) };
  },
  clip_suggestion_dismiss(input, w) {
    const { d } = open(w);
    const c = clipOf(d, input.id);
    c.suggestedCategoryId = null;
    changed(w, ["clips", "folders", "home"], { clipIds: [c.id] });
    return null;
  },
  clip_progress_set(input, w) {
    const c = open(w).d.clips.find((x) => x.id === input.id);
    if (c) c.progress = Math.min(100, Math.max(0, Math.round(Number(input.progress) || 0)));
    return null;
  },
  clip_show_in_folder(input, w) {
    clipOf(open(w).d, input.id);
    return null;
  },
  clip_picture_add(input, w) {
    const { d } = open(w);
    const c = clipOf(d, input.id);
    if (c.origin !== "app") fail("vault_read_only", "This note cannot be changed here.");
    const data = String(input.data ?? "");
    if (!isText(input.name) || !/^[A-Za-z0-9+/=\s]*$/.test(data)) fail("invalid_input", "That picture could not be read.", { kind: "field", field: "data" });
    const sizeBytes = Math.floor(data.length * 0.75);
    if (sizeBytes > 8 * 1024 * 1024) fail("invalid_input", "A picture can be at most 8 MB.", { kind: "field", field: "data" });
    const dot = input.name.lastIndexOf(".");
    const stem = dot > 0 ? input.name.slice(0, dot) : input.name;
    const ending = dot > 0 ? input.name.slice(dot) : "";
    let target = input.name;
    for (let n = 2; c.attachments.some((a) => a.target === target); n++) target = `${stem}-${n}${ending}`;
    const attachment = { target, url: picture(`${c.id}/${target}`), sizeBytes };
    c.attachments.push(attachment);
    return attachment;
  },
  clip_picture_save_copy(input, w) {
    const c = clipOf(open(w).d, input.id);
    if (!c.attachments.some((a) => a.target === input.target)) fail("not_found", "That picture is gone.");
    return null;
  },
  trash_reveal: () => null,
  tags_list(_i, w) {
    const counts = new Map<string, number>();
    for (const c of open(w).d.clips) for (const tag of c.tags) counts.set(tag, (counts.get(tag) ?? 0) + 1);
    return [...counts].map(([tag, n]) => ({ tag, clips: n })).sort((a, b) => b.clips - a.clips || a.tag.localeCompare(b.tag));
  },
  other_notes: (_i, w) => open(w).d.notes.map((n) => ({ id: n.id, title: n.title, path: n.path })),
  other_note_get(input, w) {
    const { d } = open(w);
    const n = d.notes.find((x) => x.id === input.id) ?? fail("not_found", "That note is gone.");
    remember(d, "note", n.id);
    return { note: { id: n.id, title: n.title, path: n.path }, markdown: n.markdown };
  },

  // --- links ---
  clip_titles(input, w) {
    const { v, d } = open(w);
    const words = wordsOf(input.text);
    const limit = Math.min(50, Math.max(1, input.limit ?? 10));
    const hits = d.clips.filter((c) => words.every((word) => c.title.toLowerCase().includes(word)));
    return sortClips(hits, "new").slice(0, limit).map(x => linkRef(v, x));
  },
  clip_links: (input, w) => {
    const { v, d } = open(w);
    return clipLinks(v, d, clipOf(d, input.id));
  },
  clip_by_title(input, w) {
    const { v, d } = open(w);
    const c = d.clips.find(x => input.relativePath == null ? x.title === input.title : relPath(x) === input.relativePath);
    return c ? linkRef(v, c) : null;
  },
} satisfies SomeHandlers;

export { linkTitles };

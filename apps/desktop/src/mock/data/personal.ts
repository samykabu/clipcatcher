// The Personal vault: 465 clips, six feeds, 54 articles. Made the same way every time.
import type { WaitingClipDetail } from "../../api/contract/vaults";
import type { ArticleRec, CanvasRec, ClipRec, FeedRec, VaultData } from "../engine/types";
import { nth, uuid } from "../engine/util.ts";
import { basicViews, emptyData, makeArticle, makeClip, makeFeed, settings } from "./make.ts";
import {
  ARABIC, ARABIC_ARTICLES, ARABIC_EXCERPTS, ENGLISH_EXCERPTS, FEATURED, FEED_ARTICLES, PERSONAL_TITLES, TAGS,
  archiveTitle, body,
} from "./text.ts";

const V = "personal";
export const PERSONAL_ID = uuid("vault/personal");
export const PERSONAL_PASSPHRASE = "correct horse battery staple notes";
export const PERSONAL_RECOVERY = "K7QF-2MXD-9TRA-HV4C-PL8N-W3YE";
/** The protected folder of Personal. It starts locked, with a folder below it and seven clips that nothing lists. */
export const PRIVATE_FOLDER = "Private";
export const PRIVATE_PASSWORD = "seven quiet lamps guard this drawer";
export const PRIVATE_RECOVERY = "P4TX-9LQA-6MRD-HK2V-W8NC-Y3EJ";
const PRIVATE_TITLES: [string, string][] = [
  ["Private", "Notes from the bank meeting"], ["Private", "What the doctor said in March"],
  ["Private", "A letter I have not sent"], ["Private", "Passport renewal, step by step"],
  ["Private/Taxes", "Receipts to keep for seven years"], ["Private/Taxes", "Questions for the accountant"],
  ["Private/Taxes", "Zakat worksheet for this year"],
];

const HOUR = 3600;
const DAY = 86400;
const cat = (name: string): string => uuid(`${V}/category/${name}`);

const FOLDER_TAGS: Record<string, string[]> = {
  "Inbox": ["reading"],
  "Engineering/Local-first": ["local-first", "files", "sync"],
  "Engineering/Databases": ["sqlite", "files"],
  "Engineering/Rust": ["rust"],
  "Design/Interfaces": ["interfaces"],
  "Design/Typography": ["typography"],
  "Research/Reading habits": ["reading", "markdown"],
};
const SITES = ["fieldnotes.example", "longreads.example", "smalldb.example", "quietui.example", "rustweekly.example", "syncpapers.example"];
const AUTHORS = ["Ines Calder", "Tom Okoye", "Rhea Lindqvist", "Maya Brandt", "Samir Haddad"];
const OWN = ["How I file what I read", "Re-reading as a habit", "A scale with fewer sizes"];
const STARTED: Record<string, number> = {
  "Merging edits without a server": 40, "SQLite as a document format": 65, "Lifetimes without the fear": 20,
};
const LINKS: Record<string, string[]> = {
  "Local-first, five years on": ["Your files should outlive the app", "Merging edits without a server"],
  "Plain folders as an API": ["A folder is an interface"],
  "One file, many readers": ["SQLite as a document format"],
  "How I file what I read": ["A folder is an interface", "A reading shelf that does not exist"],
};

function clips(now: number): ClipRec[] {
  const out: ClipRec[] = [];
  let k = 0;
  const order = [
    "Engineering/Local-first", "Inbox", "Design/Interfaces", "Engineering/Databases", "Research/Reading habits",
    "Engineering/Rust", "Design/Typography",
  ];
  for (const folder of order) {
    const top = folder.split("/")[0] as string;
    for (const title of PERSONAL_TITLES[folder] ?? []) {
      const inbox = folder === "Inbox";
      const own = OWN.includes(title);
      const started = STARTED[title];
      out.push(makeClip({
        vault: V, title, folder,
        markdown: FEATURED[title] ?? body(title, k, LINKS[title]),
        savedAt: now - (k * 9 + 1) * HOUR,
        tags: [...(FOLDER_TAGS[folder] ?? []), ...(k % 4 === 0 ? ["backup"] : [])],
        categoryId: inbox ? null : cat(top),
        suggestedCategoryId: inbox ? cat(nth(["Engineering", "Design", "Research"], k)) : null,
        site: nth(SITES, k), author: nth(AUTHORS, k),
        feedTitle: k % 5 === 0 ? "Field Notes" : null,
        minutes: 3 + ((k * 7) % 14),
        read: !inbox && started === undefined,
        own, progress: started ?? (inbox ? 0 : 100),
        picture: k % 4 !== 3,
      }));
      k += 1;
    }
  }
  ARABIC.forEach((a, i) => {
    out.push(makeClip({
      vault: V, title: a.title, folder: "عربي/تقنية", markdown: a.body, savedAt: now - (i * 31 + 5) * HOUR,
      tags: i % 2 === 0 ? ["files", "reading"] : ["reading"], categoryId: cat("عربي"), site: "almadar.example",
      author: "فريق التحرير", feedTitle: "مدونة المدار", minutes: 4 + i, read: i !== 1, rtl: true, picture: i !== 3,
    }));
  });
  for (let i = 0; i < 412; i++) {
    const title = archiveTitle(i);
    out.push(makeClip({
      vault: V, title, folder: "Research/Archive", markdown: body(title, i),
      savedAt: now - 21 * DAY - i * 17 * HOUR,
      tags: i % 3 === 0 ? [nth(TAGS, i), nth(TAGS, i + 4)] : [nth(TAGS, i)],
      categoryId: cat("Research"), site: nth(SITES, i + 1), author: nth(AUTHORS, i), minutes: 2 + ((i * 5) % 17),
      read: i % 8 !== 0, picture: i % 3 === 0,
    }));
  }
  return out;
}

function feeds(now: number): FeedRec[] {
  const checked = now - 25 * 60;
  return [
    makeFeed(V, "Field Notes", "fieldnotes.example", { categoryId: cat("Design"), everyMinutes: 60, suggestFirst: true, lastCheckedAt: checked }),
    makeFeed(V, "Rust Weekly", "rustweekly.example", { categoryId: cat("Engineering"), everyMinutes: 360, lastCheckedAt: checked }),
    makeFeed(V, "Small Databases", "smalldb.example", { categoryId: cat("Engineering"), everyMinutes: 360, lastCheckedAt: checked }),
    makeFeed(V, "Quiet Interfaces", "quietui.example", { categoryId: cat("Design"), everyMinutes: 360, suggestFirst: true, lastCheckedAt: checked }),
    makeFeed(V, "مدونة المدار", "almadar.example", { categoryId: cat("عربي"), everyMinutes: 1440, rtl: true, lastCheckedAt: checked }),
    makeFeed(V, "Sync Papers", "syncpapers.example", {
      categoryId: cat("Research"), everyMinutes: 360, lastCheckedAt: now - 2 * DAY, retryAfter: now + 4 * HOUR,
      problem: { kind: "moved", newUrl: "https://papers.syncpapers.example/feed.xml" },
    }),
  ];
}

function articles(now: number, list: FeedRec[], all: ClipRec[]): ArticleRec[] {
  const out: ArticleRec[] = [];
  list.forEach((feed, f) => {
    const titles = feed.rtl ? ARABIC_ARTICLES : FEED_ARTICLES[feed.title] ?? [];
    titles.forEach((title, j) => {
      const excerpt = nth(feed.rtl ? ARABIC_EXCERPTS : ENGLISH_EXCERPTS, j + f);
      out.push(makeArticle(feed, title, excerpt, now - (j * 29 + f * 3 + 2) * HOUR, { read: j >= 3 }));
    });
  });
  const by = (title: string): ArticleRec => out.find((a) => a.title === title) as ArticleRec;
  by("Reading lists are not to-do lists").later = true;
  by("One file is a fine database").later = true;
  by("What borrow checking teaches about ownership").starred = true;
  by("Defaults are decisions").starred = true;
  by("قائمة القراءة ليست واجباً مدرسياً").starred = true;
  const filed = all.find((c) => c.title === "How I file what I read");
  if (filed) by("Filing is a kind of reading").clipIds = [filed.id];
  return out;
}

function canvas(now: number, all: ClipRec[], arts: ArticleRec[]): CanvasRec {
  const id = uuid(`${V}/canvas/Local-first reading map`);
  const clip = (title: string): string => (all.find((c) => c.title === title) as ClipRec).id;
  const left = ["The exit comes before the entrance", "Your files should outlive the app", "What happens to your notes when the company closes", "A backup you have never restored is a hope", "Plain folders as an API"];
  const right = ["Merging edits without a server", "Sync is a feature, not a place", "Conflict-free does not mean surprise-free", "Local-first, five years on", "SQLite as a document format"];
  const nodes: CanvasRec["nodes"] = [];
  left.forEach((t, i) => nodes.push({ id: `n${i + 1}`, type: "clip", ref: clip(t), x: 60 + (i % 2) * 260, y: 90 + Math.floor(i / 2) * 150, w: 230, h: 120, text: null }));
  right.forEach((t, i) => nodes.push({ id: `n${i + 6}`, type: "clip", ref: clip(t), x: 700 + (i % 2) * 260, y: 90 + Math.floor(i / 2) * 150, w: 230, h: 120, text: null }));
  const article = arts.find((a) => a.title === "Sync over a folder") as ArticleRec;
  nodes.push({ id: "n11", type: "article", ref: article.id, x: 960, y: 390, w: 230, h: 120, text: null });
  nodes.push({ id: "n12", type: "note", ref: null, x: 320, y: 390, w: 230, h: 120, text: "Start here: can I leave with my files?" });
  nodes.push({ id: "n13", type: "note", ref: null, x: 380, y: 600, w: 260, h: 100, text: "Both sides meet in one file format." });
  return {
    id, name: "Local-first reading map", revision: 4, view: { x: 0, y: 0, zoom: 1 }, nodes,
    groups: [
      { id: "g1", name: "Exit before entry", categoryId: cat("Engineering"), folder: null, x: 30, y: 40, w: 560, h: 500 },
      { id: "g2", name: "Sync without a server", categoryId: cat("Research"), folder: "Engineering/Local-first", x: 670, y: 40, w: 560, h: 500 },
    ],
    edges: [
      { id: "e1", from: "n1", to: "n2", label: "leads to" },
      { id: "e2", from: "n2", to: "n6", label: "leads to" },
      { id: "e3", from: "n10", to: "n13", label: "one file format" },
      { id: "e4", from: "n6", to: "n7", label: null },
      { id: "e5", from: "n12", to: "n1", label: null },
    ],
    updatedAt: now - 2 * DAY,
  };
}

export function buildPersonal(now: number): VaultData {
  const d = emptyData("D:\\Exports\\Personal");
  d.folders = [
    "Inbox", "Engineering", "Engineering/Rust", "Engineering/Databases", "Engineering/Local-first", "Design",
    "Design/Interfaces", "Design/Typography", "Research", "Research/Reading habits", "Research/Archive", "عربي", "عربي/تقنية",
    // Empty folders for the AI key form: two normal ones and two protected ones.
    "Tech", "Recipes", "Private", "Family",
  ];
  d.protectedFolders = { Family: "open" };
  d.defaultFolder = "Engineering/Local-first";
  d.settings = settings(d.defaultFolder, "D:\\Exports\\Personal");
  d.recentFolders = ["Engineering/Local-first", "Inbox", "Design/Interfaces", "Research/Archive", "عربي/تقنية"];
  d.categories = ["Engineering", "Design", "Research", "عربي"].map((name) => ({ id: cat(name), name }));
  d.clips = clips(now);
  d.protected = [{
    path: PRIVATE_FOLDER, folderId: uuid(`${V}/folder/${PRIVATE_FOLDER}`), locked: true, damaged: false, password: PRIVATE_PASSWORD,
    recoveryKey: PRIVATE_RECOVERY, pendingRecoveryKey: null, hello: false, jobId: null, lastResult: null, files: [], waiting: true, arrived: 0, held: 0, recent: [], gone: false,
    hidden: {
      at: PRIVATE_FOLDER, folders: ["Private/Taxes"],
      clips: PRIVATE_TITLES.map(([folder, title], i) => makeClip({
        vault: V, title, folder, markdown: body(title, i), savedAt: now - (i * 53 + 7) * HOUR, tags: ["private", ...(i % 2 ? ["money"] : [])],
        categoryId: null, site: i % 3 === 0 ? null : nth(SITES, i), own: i % 3 === 0, minutes: 2 + i, read: i > 1, picture: i % 2 === 0,
      })),
    },
  }];
  d.notes = [
    { id: uuid(`${V}/note/1`), title: "Reading plan for January", path: "Reading plan for January.md", markdown: "# Reading plan for January\n\n- Finish the local-first shelf\n- One long piece a week\n- No new feeds until February\n" },
    { id: uuid(`${V}/note/2`), title: "Books to borrow", path: "lists/Books to borrow.md", markdown: "# Books to borrow\n\n- A history of the index card\n- The shape of a page\n" },
    { id: uuid(`${V}/note/3`), title: "Backup checklist", path: "lists/Backup checklist.md", markdown: "# Backup checklist\n\n1. Copy the folder\n2. Restore one file\n3. Write the date here\n" },
    { id: uuid(`${V}/note/4`), title: "Ideas for the newsletter", path: "Ideas for the newsletter.md", markdown: "# Ideas for the newsletter\n\nShort notes, one idea each.\n" },
  ];
  d.feeds = feeds(now);
  d.articles = articles(now, d.feeds, d.clips);
  d.lastCheckedAt = now - 25 * 60;
  d.views = basicViews(V);
  d.canvases = [canvas(now, d.clips, d.articles)];
  const first = (title: string): string => (d.clips.find((c) => c.title === title) as ClipRec).id;
  d.recent = [
    { kind: "clip", id: first("Your files should outlive the app") },
    { kind: "clip", id: first("Merging edits without a server") },
    { kind: "folder", id: "Engineering/Local-first" },
    { kind: "canvas", id: (d.canvases[0] as CanvasRec).id },
    { kind: "clip", id: first("ملفّاتك لك، فلا تتركها رهينة تطبيق") },
    { kind: "feed", id: (d.feeds[0] as FeedRec).id },
  ];
  d.pdfNames = ["Local-first.pdf"];
  return d;
}

/** The three clips that arrive while Personal is locked. One of them has no proof of origin. */
export function personalWaiting(now: number, round: number): WaitingClipDetail[] {
  const make = (n: number, title: string, state: WaitingClipDetail["state"], url: string, markdown: string): WaitingClipDetail => ({
    requestId: uuid(`${V}/waiting/${round}/${n}`), state, arrivedAt: now - n * 240, sizeBytes: markdown.length + 300,
    title: `${title}${round > 1 ? ` (${round})` : ""}`, folder: state === "filed" ? "Inbox" : null, clipId: null, claimedUrl: url, pictures: n === 1 ? 2 : 0, markdown,
  });
  return [
    make(1, "Why small tools last", "filed", "https://longreads.example/posts/small-tools-last", "Small tools do one thing, so there is less of them to break.\n\nSaved while the vault was locked.\n"),
    make(2, "A checklist for moving notes", "filed", "https://fieldnotes.example/posts/moving-notes", "Export first, then count the files, then open three of them by hand.\n"),
    make(3, "Untitled page", "unknown_origin", "https://unknown.example/page", "This file was in the waiting folder, but it does not carry this vault's mark.\n\nLook at it before you keep it.\n"),
  ];
}

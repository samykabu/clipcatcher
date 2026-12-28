// The Company vault (plain, small) and the Archive vault (encrypted, locked).
import type { ArticleRec, ClipRec, VaultData } from "../engine/types";
import { nth, uuid } from "../engine/util.ts";
import { basicViews, emptyData, makeArticle, makeClip, makeFeed, settings, view } from "./make.ts";
import { ENGLISH_EXCERPTS, archiveTitle, body } from "./text.ts";

export const COMPANY_ID = uuid("vault/company");
export const ARCHIVE_ID = uuid("vault/archive");
export const ARCHIVE_PASSPHRASE = "old shelves keep quiet secrets";
export const ARCHIVE_RECOVERY = "R2DM-8KXA-4TQZ-JN6B-Y9PL-C5WH";

const HOUR = 3600;
const DAY = 86400;

const COMPANY_CLIPS: [folder: string, title: string, category: string][] = [
  ["Inbox", "Notes from the supplier call", ""],
  ["Inbox", "A shorter weekly report", ""],
  ["Clients/Northwind", "Northwind: what they asked for in spring", "Clients"],
  ["Clients/Northwind", "Northwind renewal checklist", "Clients"],
  ["Clients/Northwind", "How Northwind files its orders", "Clients"],
  ["Clients/Harbor", "Harbor: a first site visit", "Clients"],
  ["Clients/Harbor", "Harbor delivery windows", "Clients"],
  ["Standards", "Record keeping rules, in plain words", "Standards"],
  ["Standards", "What the new labelling standard changes", "Standards"],
  ["Standards", "Audit trail basics", "Standards"],
  ["Team", "How we write decisions down", "Team"],
  ["Team", "Meeting notes that people read", "Team"],
  ["Team/Hiring", "Interview questions worth keeping", "Team"],
  ["Team/Hiring", "A first week plan for new colleagues", "Team"],
];

export function buildCompany(now: number): VaultData {
  const V = "company";
  const cat = (name: string): string => uuid(`${V}/category/${name}`);
  const d = emptyData("D:\\Work\\Company notes\\exports");
  d.folders = ["Inbox", "Clients", "Clients/Northwind", "Clients/Harbor", "Standards", "Team", "Team/Hiring"];
  d.defaultFolder = "Inbox";
  d.settings = settings("Inbox", "D:\\Work\\Company notes\\exports");
  d.recentFolders = ["Clients/Northwind", "Inbox", "Standards"];
  d.categories = ["Clients", "Standards", "Team"].map((name) => ({ id: cat(name), name }));
  d.clips = COMPANY_CLIPS.map(([folder, title, category], k): ClipRec => makeClip({
    vault: V, title, folder, markdown: body(title, k + 3, k === 3 ? ["Northwind: what they asked for in spring"] : []),
    savedAt: now - (k * 20 + 3) * HOUR, tags: [nth(["clients", "standards", "team", "process"], k)],
    categoryId: category ? cat(category) : null, suggestedCategoryId: category ? null : cat("Team"),
    site: nth(["industrybrief.example", "standardswatch.example", "intranet.example"], k), author: nth(["Dana Whitlow", "Ravi Menon"], k),
    feedTitle: k % 4 === 1 ? "Industry Brief" : null, minutes: 2 + (k % 6), read: k > 3, picture: k % 2 === 0,
  }));
  d.notes = [{ id: uuid(`${V}/note/1`), title: "Team handbook", path: "Team handbook.md", markdown: "# Team handbook\n\nHow we work, who to ask, and where things are kept.\n" }];
  d.feeds = [
    makeFeed(V, "Industry Brief", "industrybrief.example", { categoryId: cat("Clients"), everyMinutes: 360, suggestFirst: true, lastCheckedAt: now - HOUR }),
    makeFeed(V, "Standards Watch", "standardswatch.example", { categoryId: cat("Standards"), everyMinutes: 1440, lastCheckedAt: now - HOUR }),
  ];
  const titles = [
    ["Freight prices settle after a long year", "Three questions buyers ask now", "A plain guide to the new customs form", "What small suppliers do well", "Warehouses and the four day week", "Signals worth watching"],
    ["Draft labelling rules open for comment", "Record keeping: the 2027 timetable", "A reader's guide to clause 9", "When a standard is withdrawn", "Notes from the committee meeting"],
  ];
  d.articles = [];
  d.feeds.forEach((feed, f) => (titles[f] ?? []).forEach((title, j) => {
    d.articles.push(makeArticle(feed, title, nth(ENGLISH_EXCERPTS, j + f), now - (j * 26 + f * 5 + 1) * HOUR, { read: j >= 2, starred: j === 4 && f === 0 }));
  }));
  d.lastCheckedAt = now - HOUR;
  d.views = [...basicViews(V), view(V, 5, { kind: "clips", name: "By client", layout: "board", group: "folder" })];
  const clients = d.clips.filter((c) => c.folder.startsWith("Clients/"));
  d.canvases = [{
    id: uuid(`${V}/canvas/Client map`), name: "Client map", revision: 2, view: { x: 0, y: 0, zoom: 1 },
    nodes: clients.map((c, i) => ({ id: `n${i + 1}`, type: "clip" as const, ref: c.id, x: 60 + (i % 3) * 260, y: 80 + Math.floor(i / 3) * 160, w: 230, h: 120, text: null })),
    groups: [{ id: "g1", name: "Clients", categoryId: cat("Clients"), folder: null, x: 30, y: 30, w: 830, h: 380 }],
    edges: [{ id: "e1", from: "n1", to: "n2", label: "renewal" }],
    updatedAt: now - 5 * DAY,
  }];
  d.recent = [{ kind: "clip", id: (d.clips[2] as ClipRec).id }, { kind: "folder", id: "Clients/Northwind" }];
  return d;
}

/** What the Archive vault holds once it is unlocked: 412 old clips by year. */
export function buildArchive(now: number): VaultData {
  const V = "archive";
  const d = emptyData("E:\\Exports");
  d.folders = ["Inbox", "2019", "2020", "2021", "2022"];
  d.defaultFolder = d.settings.defaultFolder = "Inbox";
  d.recentFolders = ["2022"];
  d.categories = [{ id: uuid(`${V}/category/Old reading`), name: "Old reading" }];
  d.clips = [];
  for (let i = 0; i < 412; i++) {
    const title = archiveTitle(i + 5);
    d.clips.push(makeClip({
      vault: V, title, folder: nth(["2019", "2020", "2021", "2022"], Math.floor(i / 103)), markdown: body(title, i + 2),
      savedAt: now - 400 * DAY - i * 2 * DAY, tags: ["archive"], categoryId: (d.categories[0] as { id: string }).id,
      minutes: 3 + (i % 9), read: true, picture: false,
    }));
  }
  d.views = basicViews(V);
  const none: ArticleRec[] = [];
  d.articles = none;
  return d;
}

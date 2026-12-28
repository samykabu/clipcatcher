/** Invented content for screenshots and layout checks. */
import { createHash } from "node:crypto";

/** The id the extension keeps for the present app's one vault, D:/Notes. Its path is never stored. */
export const NOTES = "p-" + createHash("sha256").update("d:/notes").digest("hex").slice(0, 24);
export const vaults = [
  { id: "3f2b8c1e-6a4d-4e9b-9c57-0d1e2f3a4b5c", name: "Personal", encrypted: true, locked: false, open: true },
  { id: "9a7c5e31-2b4d-4f60-8e12-a1b2c3d4e5f6", name: "Company", encrypted: true, locked: true, open: false },
];
export const feeds = [
  { url: "https://orbitnotes.example/feed.xml", format: "rss", title: "مدونة المدار" },
  { url: "https://orbitnotes.example/software/atom.xml", format: "atom", title: "Orbit Notes: software" },
];
export const folders = [
  ["Design", 14], ["Design/Color", 5], ["Design/Typography", 9], ["Recipes", 7], ["Research", 31], ["Research/Interfaces", 12],
  ["Research/Interfaces/Local first", 6], ["Research/Reading", 8], ["Travel", 3], ["Work", 22], ["Work/Reports", 4],
  ["Work/Reports/A long folder name that has to be cut somewhere in the row", 2], ["تقنية", 11], ["تقنية/أدوات", 6],
].map(([path, clips]) => ({ path, clips }));

export const article = {
  url: "https://orbitnotes.example/2026/files-you-own",
  title: "ملفّاتك لك، فلا تتركها رهينة تطبيق",
  markdown: "# ملفّاتك لك، فلا تتركها رهينة تطبيق\n\nملفّاتك لك، فلا تتركها رهينة تطبيق.\n",
  feeds, folders, clips: 146, categories: ["Design", "Technology", "تقنية"], suggested: "Technology",
  following: [{ feedUrl: feeds[1].url, category: "Technology" }],
  local: { vaults: { [NOTES]: { folder: "Research/Interfaces/Local first",
    recents: ["Research/Interfaces/Local first", "Design/Typography", "Work/Reports", "تقنية/أدوات"] } } },
};

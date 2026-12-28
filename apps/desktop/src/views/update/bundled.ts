// The release notes that ship inside the window: apps/desktop/release-notes/<version>.md and its pictures.
import { compareVersions, isVersion, parseNotes, type Release } from "./notes.ts";

const texts = import.meta.glob<string>("../../../release-notes/[0-9]*.md", { eager: true, query: "?raw", import: "default" });
const urls = import.meta.glob<string>("../../../release-notes/[0-9]*.{png,webp,jpg}", { eager: true, query: "?url", import: "default" });

const name = (path: string) => path.slice(path.lastIndexOf("/") + 1);
const PICTURES = new Map(Object.entries(urls).map(([path, url]) => [name(path), url]));

/** Every version with notes, newest first. */
export const RELEASES: Release[] = Object.entries(texts)
  .map(([path, text]) => ({ version: name(path).replace(/\.md$/, ""), text }))
  .filter(file => isVersion(file.version))
  .map(file => {
    // A file that does not follow the rules is caught by the test; the window shows what it can read.
    try { return { version: file.version, notes: parseNotes(file.text, true) }; } catch { return { version: file.version, notes: parseNotes(file.text) }; }
  })
  .sort((a, b) => compareVersions(b.version, a.version));

/** The address of a picture that ships with the notes. */
export const pictureUrl = (file: string): string | undefined => PICTURES.get(file);

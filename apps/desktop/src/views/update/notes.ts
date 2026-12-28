// Release notes: the text of apps/desktop/release-notes/<version>.md, and the notes an update offer carries.
// No window and no bundler here, so tests and scripts/ci/update-manifest.mjs read the same rules.

export interface Note { text: string; picture?: { alt: string; file: string } }
export interface Release { version: string; notes: Note[] }

const PICTURE = /^!\[([^\]]*)\]\(([a-z0-9][a-z0-9.-]*\.(?:png|webp|jpg))\)$/;
/** Longest note the window shows: a sentence or two. */
export const NOTE_LIMIT = 240;

/**
 * Reads notes: one per line that starts with "- ", optionally followed by a picture line.
 * `strict` (the files that ship): anything else is an error. Otherwise (text from an update offer, which
 * the app did not write) every other line is taken as a note of its own and pictures are left out.
 */
export function parseNotes(text: string, strict = false): Note[] {
  const notes: Note[] = [];
  for (const [index, raw] of text.replaceAll("\r\n", "\n").split("\n").entries()) {
    const line = raw.trim();
    if (!line) continue;
    const picture = PICTURE.exec(line);
    if (picture) {
      const last = notes.at(-1);
      if (strict && (!last || last.picture || !picture[1])) throw new Error(`Line ${index + 1}: a picture needs a note above it and words that say what it shows.`);
      if (strict && last) last.picture = { alt: picture[1]!, file: picture[2]! };
      continue;
    }
    if (line.startsWith("- ")) notes.push({ text: line.slice(2).trim() });
    else if (strict) throw new Error(`Line ${index + 1}: a note starts with "- ".`);
    else notes.push({ text: line.replace(/^[-*#]+\s*/, "") });
    const note = notes.at(-1)!;
    if (strict && (!note.text || note.text.length > NOTE_LIMIT || !/[.!?]$/.test(note.text) || /[<>`*_#\[\]]|https?:/.test(note.text)))
      throw new Error(`Line ${index + 1}: a note is one or two plain sentences of at most ${NOTE_LIMIT} characters, without markup or links.`);
  }
  return notes.filter(note => note.text).map(note => strict ? note : { text: note.text.slice(0, NOTE_LIMIT * 2) });
}

/** The sentences alone, one per line with "- ": what latest.json and the release page carry. */
export function plainNotes(notes: Note[]): string {
  return notes.map(note => "- " + note.text).join("\n");
}

function parts(version: string): { numbers: number[]; pre: string } | null {
  const match = /^v?(\d+)\.(\d+)\.(\d+)(?:-([0-9A-Za-z.-]+))?(?:\+.*)?$/.exec(version.trim());
  return match ? { numbers: [Number(match[1]), Number(match[2]), Number(match[3])], pre: match[4] ?? "" } : null;
}
export const isVersion = (version: string): boolean => parts(version) !== null;

/** Negative when `a` is older than `b`. A pre-release is older than its release. Not a version: oldest. */
export function compareVersions(a: string, b: string): number {
  const x = parts(a), y = parts(b);
  if (!x || !y) return (x ? 1 : 0) - (y ? 1 : 0);
  for (let i = 0; i < 3; i++) if (x.numbers[i] !== y.numbers[i]) return x.numbers[i]! - y.numbers[i]!;
  if (x.pre === y.pre) return 0;
  if (!x.pre || !y.pre) return x.pre ? -1 : 1;
  return x.pre.localeCompare(y.pre, "en", { numeric: true });
}

/**
 * What to tell someone who last saw `since` and now runs `current`: every release after `since` up to
 * `current`, newest first. Without `since`: every release up to `current`.
 */
export function newsSince(releases: Release[], since: string | null, current: string): Release[] {
  return releases
    .filter(release => release.notes.length && compareVersions(release.version, current) <= 0 && (since === null || compareVersions(release.version, since) > 0))
    .sort((a, b) => compareVersions(b.version, a.version));
}

/** "4.2 of 12.6 MB", or "4.2 MB" while the size is not known. */
export function sizeText(received: number, total: number | null): string {
  const mb = (bytes: number) => (bytes / 1048576).toFixed(1);
  return total ? `${mb(Math.min(received, total))} of ${mb(total)} MB` : `${mb(received)} MB`;
}

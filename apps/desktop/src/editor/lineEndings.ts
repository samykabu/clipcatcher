// CodeMirror keeps "\n" only. The file's own line endings and byte order mark are kept
// beside the document and followed through every edit, so saving writes them back.

export interface Opened {
  /** What the editor shows: no byte order mark, every line ending "\n". */
  text: string;
  /** The ending of each line break, in order. */
  eols: string[];
  bom: boolean;
  /** The text as it was given. */
  source: string;
}

export function openSource(source: string): Opened {
  const bom = source.startsWith("\ufeff");
  const eols: string[] = [];
  const text = (bom ? source.slice(1) : source).replace(/\r\n|\r|\n/g, (eol) => { eols.push(eol); return "\n"; });
  return { text, eols, bom, source };
}

/** One change: `line` is the index of the line it starts in, `removed` and `added` count line breaks. */
export interface BreakChange { line: number; removed: number; added: number; }

/** A new line break ends the way the lines beside it do. Changes are in document order, in old line numbers. */
export function mapEols(eols: readonly string[], changes: readonly BreakChange[], fallback = "\n"): string[] {
  if (!changes.some(({ removed, added }) => removed || added)) return eols as string[];
  const next = eols.slice();
  let shift = 0;
  for (const { line, removed, added } of changes) {
    if (!removed && !added) continue;
    const at = line + shift;
    const style = next[at - 1] ?? next[at] ?? next[at + removed] ?? fallback;
    next.splice(at, removed, ...Array<string>(added).fill(style));
    shift += added - removed;
  }
  return next;
}

/** The text to save. An unchanged note is its own source, byte for byte. */
export function closeSource(text: string, eols: readonly string[], opened: Opened): string {
  if (text === opened.text) return opened.source;
  const lines = text.split("\n");
  let out = opened.bom ? "\ufeff" : "";
  for (let i = 0; i < lines.length; i++) {
    out += lines[i];
    if (i === lines.length - 1) break;
    const eol = eols[i] ?? "\n";
    // A lone "\r" straight before a "\n" would read as one break: write it as "\r\n", which cannot fuse.
    out += eol === "\r" && lines[i + 1] === "" && (i + 1 === lines.length - 1 ? false : eols[i + 1] === "\n") ? "\r\n" : eol;
  }
  return out;
}

/** The ending most lines use, for a note that has none yet to copy. */
export function commonEol(eols: readonly string[]): string {
  let crlf = 0, lf = 0, cr = 0;
  for (const eol of eols) eol === "\r\n" ? crlf++ : eol === "\n" ? lf++ : cr++;
  return crlf > lf && crlf >= cr ? "\r\n" : cr > lf ? "\r" : "\n";
}

// Pure UI helpers (no Tauri, no DOM) — unit-tested in test/format.test.mjs.

/** True for http/https URLs only (F04: constrain to HTTP(S)). */
export function isHttpUrl(value: string): boolean {
  try {
    const u = new URL(value);
    return u.protocol === "http:" || u.protocol === "https:";
  } catch {
    return false;
  }
}

/** Display form of a feed URL: host + path, no scheme, no www, no trailing slash. */
export function formatFeedUrl(value: string): string {
  try {
    const u = new URL(value);
    const host = u.hostname.replace(/^www\./, "");
    const path = u.pathname.replace(/\/+$/, "");
    return host + path;
  } catch {
    return value;
  }
}

/** Display title for a subscription: user title, else host, else raw URL. */
export function titleFromSubscription(sub: {
  title: string | null;
  feed_url: string;
}): string {
  if (sub.title && sub.title.trim().length > 0) return sub.title;
  try {
    return new URL(sub.feed_url).hostname.replace(/^www\./, "");
  } catch {
    return sub.feed_url;
  }
}

/**
 * Friendly display for a failed command error: Tauri serializes command
 * errors as plain strings, sometimes with a noisy prefix like
 * "error invoking command tauri://...: <message>". Show only the message.
 */
export function errorMessage(err: unknown): string {
  const raw = err && typeof err === "object" && "message" in err && typeof err.message === "string"
    ? err.message
    : String(err);
  // The invoke URL itself contains ":" (tauri://…), so the FIRST ": " after
  // "error invoking command" is the prefix separator — everything after it
  // is the command's message.
  const prefix = "error invoking command ";
  const idx = raw.indexOf(prefix);
  if (idx !== -1) {
    const rest = raw.slice(idx + prefix.length);
    const sep = rest.indexOf(": ");
    if (sep !== -1) return rest.slice(sep + 2).trim() || "unknown error";
  }
  return raw.trim() || "unknown error";
}

const SIZE_UNITS = ["kB", "MB", "GB", "TB", "PB"];
/**
 * A size as people read it: "640 bytes", "12 kB", "340 MB", "2.5 TB". The one place sizes are written.
 * Units are decimal, as disks are sold. Below ten of a unit from MB up one decimal is kept.
 * `round` is "up" for what something needs and "down" for what is free, so neither promises too much.
 */
export function formatSize(bytes: number, round: "near" | "up" | "down" = "near"): string {
  if (!Number.isFinite(bytes) || bytes < 0) return "unknown size";
  const fit = round === "up" ? Math.ceil : round === "down" ? Math.floor : Math.round;
  if (bytes < 1000) { const whole = fit(bytes); return whole === 1 ? "1 byte" : `${whole} bytes`; }
  let value = bytes, unit = -1;
  // The step up happens on the written number, so 999.6 kB reads "1 MB", never "1000 kB".
  const written = () => { const steps = unit >= 1 && value < 10 ? 10 : 1; return fit(value * steps) / steps; };
  do { unit += 1; value = bytes / 1000 ** (unit + 1); } while (written() >= 1000 && unit < SIZE_UNITS.length - 1);
  return `${written().toLocaleString("en")} ${SIZE_UNITS[unit]}`;
}

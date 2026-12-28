// Right-to-left text. The window itself stays left to right; names and content follow their own script.
const strongRtl = /[\u0590-\u08ff\ufb1d-\ufdff\ufe70-\ufefc]/;
const strongLtr = /[A-Za-z\u00c0-\u024f\u0370-\u03ff\u0400-\u04ff]/;

/** The direction of the first letter that has one, as browsers do for dir="auto". */
export function dirOf(text: string): "rtl" | "ltr" {
  for (const ch of text) {
    if (strongRtl.test(ch)) return "rtl";
    if (strongLtr.test(ch)) return "ltr";
  }
  return "ltr";
}
export const isRtl = (text: string) => dirOf(text) === "rtl";
/** Props for an element that shows a name or a line of content. */
export const bidi = (text: string) => isRtl(text) ? { dir: "rtl" as const, lang: "ar" } : {};

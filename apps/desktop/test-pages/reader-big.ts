// For the speed tests only (?big=5000 on test-pages/reader.html): answers the list commands with thousands
// of made-up articles and search results, long Arabic titles among them, in front of the mock backend.
interface Internals { invoke: (cmd: string, args?: Record<string, unknown>, options?: unknown) => Promise<unknown> }
const AR = "ملفّاتك لك، فلا تتركها رهينة تطبيق واحد مهما بدا مريحاً اليوم، فالتطبيقات تتغيّر والملفّات النصّية تبقى مقروءة بعد عشرين سنة";
export function installBig(count: number) {
  const internals = (window as unknown as { __TAURI_INTERNALS__: Internals }).__TAURI_INTERNALS__;
  const real = internals.invoke.bind(internals);
  const now = Math.floor(Date.now() / 1000);
  const card = (i: number) => ({ id: "big" + i, feedId: "bigfeed" + (i % 5), feedTitle: i % 7 === 3 ? "مدونة المدار" : "Feed " + (i % 5), title: i % 7 === 3 ? `${AR} ${i}` : i % 11 === 5 ? `Rust ملفات ${i}: a mixed title that goes on and on to see how a very long line is cut in every layout of the list` : `Article number ${i} about plain files`,
    url: "https://big.example/a/" + i, excerpt: "A short piece with one clear idea and a worked example you can try today.", authors: [], publishedAt: now - i * 600, minutes: 3 + (i % 9), read: i % 4 === 0, later: false, starred: false,
    clipIds: [], rtl: i % 7 === 3, picture: null });
  const all = Array.from({ length: count }, (_, i) => card(i));
  const page = <T,>(list: T[], request: { cursor?: string | null; limit?: number }) => { const from = request.cursor ? Number(request.cursor) : 0, limit = request.limit ?? 30;
    return { items: list.slice(from, from + limit), nextCursor: from + limit < list.length ? String(from + limit) : null, total: list.length }; };
  internals.invoke = async (cmd, args, options) => {
    const request = (args?.request ?? {}) as { cursor?: string | null; limit?: number; text?: string; query?: { status?: string; search?: string }; id?: string };
    if (cmd === "articles_page") {
      const status = request.query?.status, words = (request.query?.search ?? "").toLowerCase();
      const list = all.filter((item) => (!status || status === "all" || item.read === (status === "read")) && (!words || item.title.toLowerCase().includes(words)));
      return { ...page(list, request), counts: { unread: all.filter((item) => !item.read).length, read: all.filter((item) => item.read).length, all: all.length } };
    }
    if (cmd === "articles_groups") { const status = request.query?.status; const n = all.filter((item) => !status || status === "all" || item.read === (status === "read")).length; return n ? [{ key: "earlier", name: "Earlier", articles: n, unread: 0 }] : []; }
    if (cmd === "article_get" && request.id?.startsWith("big")) { const item = all[Number(request.id.slice(3))]!; item.read = true;
      return { card: item, content: `<h1>${item.title}</h1>` + "<p>Most apps ask you to trust them with your work. The better ones hand it back in a form you can read without them.</p>".repeat(12), categoryId: null, filing: { targets: [], suggested: null, alike: 0 } }; }
    if (cmd === "articles_mark") return { changed: [] };
    if (cmd === "search_page") {
      const text = (request.text ?? "").toLowerCase().split(/\s+/)[0] ?? "";
      const list = all.filter((item) => item.title.toLowerCase().includes(text)).map((item, i) => ({ kind: i < count / 2 ? "clip" : "article", id: item.id, title: [{ text: item.title, hit: false }],
        snippet: [{ text: "… " + item.excerpt + " ", hit: false }, { text: text || "files", hit: true }, { text: " …", hit: false }], place: i < count / 2 ? "Research/Archive" : item.feedTitle, tags: i % 3 ? [] : ["files"], at: item.publishedAt, minutes: item.minutes,
        read: item.read, rtl: item.rtl, picture: null }));
      const got = page(list, request);
      return { ...got, clips: Math.min(list.length, Math.ceil(count / 2)), articles: Math.max(0, list.length - Math.ceil(count / 2)), words: [] };
    }
    if (cmd === "switcher_find") { const text = (request.text ?? "").toLowerCase(); return all.filter((item) => item.title.toLowerCase().includes(text)).slice(0, request.limit ?? 12).map((item) => ({ kind: "article", id: item.id, title: item.title, detail: item.feedTitle, rtl: item.rtl })); }
    return real(cmd, args, options);
  };
}
